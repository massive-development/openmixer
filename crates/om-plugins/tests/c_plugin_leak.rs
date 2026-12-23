//! Leak check for the C-ABI plugin load, process, unload and teardown path.
//!
//! A counting allocator tracks live host heap bytes across repeated full cycles. The C plugin's
//! own `calloc`/`free` allocations are not seen by the Rust allocator; run this test binary under
//! valgrind to check them too:
//! `valgrind --leak-check=full --errors-for-leak-kinds=definite,indirect --error-exitcode=9 <binary> --test-threads=1`

mod common;

use om_core::{ParameterRouter, ParameterTarget};
use om_plugins::{InsertAt, InsertPoint, InsertRefused, PluginRegistry, ProcessStage};
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};

/// Counts live heap bytes (alloc minus dealloc) across all threads.
struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);

// SAFETY: forwards every call to the system allocator unchanged and only adds to a counter.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract, which we pass on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        // SAFETY: `ptr` and `layout` come from a matching `alloc` call, as the caller guarantees.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LIVE.fetch_add(
            new_size as isize - layout.size() as isize,
            Ordering::Relaxed,
        );
        // SAFETY: forwarded unchanged from the caller, who upholds `GlobalAlloc::realloc`'s contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const STAGE: &str = "example.c-params";

#[derive(Default)]
struct Slots {
    live: Mutex<Option<Box<dyn ProcessStage>>>,
    retired: Mutex<Vec<Box<dyn ProcessStage>>>,
}

impl InsertPoint for Slots {
    fn channel_count(&self) -> usize {
        2
    }

    fn set_insert(
        &self,
        _at: InsertAt,
        _slot: usize,
        stage: Option<Box<dyn ProcessStage>>,
    ) -> Result<(), InsertRefused> {
        let old = std::mem::replace(&mut *self.live.lock().unwrap(), stage);
        self.retired.lock().unwrap().extend(old);
        Ok(())
    }
}

fn one_cycle(library: &Path) {
    let mut registry = PluginRegistry::new();
    let router = Arc::new(ParameterRouter::new());
    registry.bind_router(Some(Arc::clone(&router)));
    registry.load_library(library).expect("load");
    let slots = Arc::new(Slots::default());
    let point: Arc<dyn InsertPoint> = slots.clone();
    registry
        .attach_stage(STAGE, &point, InsertAt::Master, 0)
        .expect("attach");
    {
        let mut live = slots.live.lock().unwrap();
        let stage = live.as_mut().expect("stage attached");
        stage.prepare(48_000.0, 256);
        assert!(router.set_parameter(&format!("{STAGE}.gain"), 0.5));
        assert!(router.set_parameter(&format!("{STAGE}.tone"), 1.0));
        let (mut left, mut right) = (vec![0.5_f32; 256], vec![0.5_f32; 256]);
        stage.process(&mut left, &mut right);
    }
    assert!(registry.unload("org.openmixer.example.c-params"));
    drop(registry);
    // Clears the detached stages, which destroys the instances and releases the library.
    slots.retired.lock().unwrap().clear();
}

#[test]
fn c_plugin_load_process_unload_and_drop_does_not_leak() {
    let Some(library) = common::c_library() else {
        return;
    };
    for _ in 0..4 {
        one_cycle(&library);
    }
    let baseline = LIVE.load(Ordering::Relaxed);
    let cycles = 100;
    for _ in 0..cycles {
        one_cycle(&library);
    }
    let grown = LIVE.load(Ordering::Relaxed) - baseline;
    eprintln!("live heap growth over {cycles} C plugin cycles: {grown} bytes");
    assert!(
        grown < 4096,
        "live heap grew by {grown} bytes over {cycles} C plugin cycles (baseline {baseline})"
    );
}
