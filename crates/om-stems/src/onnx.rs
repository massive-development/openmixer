//! The ONNX Runtime network behind [`StemInference`] (feature `onnx`). Safe `ort` API only, so the
//! crate keeps `forbid(unsafe_code)`. The model file comes from the verified download
//! ([`crate::WeightManager`]); its tensor names and shapes are the [`ModelContract`].

use crate::contract::ModelContract;
use crate::device::{open_on_device, Device, DeviceOutcome};
use crate::ort_options::{GraphOptimization, OrtOptions};
use crate::pipeline::{RunStop, SegmentInput, SegmentOutput, StemInference};
use crate::separator::StemError;
use ort::ep;
use ort::session::builder::{GraphOptimizationLevel, SessionBuilder};
use ort::session::{RunOptions, Session};
use ort::value::{TensorElementType, TensorRef, ValueType};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct OrtInference {
    /// `None` while resting; the next run opens it again from `model` and `options`.
    session: Option<Session>,
    model: PathBuf,
    options: OrtOptions,
    contract: ModelContract,
    /// Every run goes through these options, so another thread can set their terminate flag.
    stop: Arc<OrtStop>,
    device: DeviceOutcome,
}

/// ONNX Runtime's run-termination flag (`RunOptions::terminate`, checked between graph nodes).
struct OrtStop(RunOptions);

impl RunStop for OrtStop {
    fn stop(&self) {
        // A failure leaves the run going to its end, which costs time, not correctness.
        let _ = self.0.terminate();
    }

    fn reset(&self) {
        let _ = self.0.unterminate();
    }
}

fn ort_err(e: impl std::fmt::Display) -> StemError {
    StemError::Inference(e.to_string())
}

/// Half the cores (at least one): separation runs beside the audio engine and the UI.
pub fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get() / 2)
        .max(1)
}

impl OrtInference {
    /// Loads `model` (an ONNX file already verified against its manifest) on `device` with the
    /// default [`OrtOptions`]. `threads` defaults to [`default_threads`] and is capped at the
    /// number of cores.
    ///
    /// A device other than CPU that cannot be used (its provider not built or not wired, or the
    /// session failing to build on it) falls back to a CPU session, with one log line; where it
    /// ended up is [`Self::device_outcome`].
    ///
    /// # Errors
    /// An invalid contract, or the CPU session failing (missing file, wrong tensor names).
    pub fn load(
        model: &Path,
        contract: ModelContract,
        threads: Option<usize>,
        device: Device,
    ) -> Result<Self, StemError> {
        let options = OrtOptions {
            threads,
            ..OrtOptions::default()
        };
        Self::load_with(model, contract, &options, device)
    }

    /// [`Self::load`] with explicit session `options`.
    ///
    /// # Errors
    /// As [`Self::load`].
    pub fn load_with(
        model: &Path,
        contract: ModelContract,
        options: &OrtOptions,
        device: Device,
    ) -> Result<Self, StemError> {
        contract.validate().map_err(StemError::Invalid)?;
        let (mut net, outcome) = open_on_device(device, |d| {
            Self::load_on(model, contract.clone(), options, d)
        })?;
        net.device = outcome;
        Ok(net)
    }

    /// Where this session was asked to run and runs.
    pub fn device_outcome(&self) -> &DeviceOutcome {
        &self.device
    }

    /// Loads on exactly `device` (a resolved one), with no fallback.
    fn load_on(
        model: &Path,
        contract: ModelContract,
        options: &OrtOptions,
        device: Device,
    ) -> Result<Self, StemError> {
        crate::onnx_runtime::ensure_loaded().map_err(|e| StemError::Inference(e.to_string()))?;
        device
            .check_supported()
            .map_err(|e| StemError::Inference(e.to_string()))?;
        let session = open_session(model, &contract, options, device)?;
        if device != Device::Cpu {
            tracing::info!(device = %device, "stems: execution provider registered");
        }
        let stop = Arc::new(OrtStop(run_options(options)?));
        Ok(Self {
            session: Some(session),
            model: model.to_path_buf(),
            options: options.clone(),
            contract,
            stop,
            device: DeviceOutcome::direct(device),
        })
    }
}

/// A session for `model` on exactly `device`, checked against the contract.
fn open_session(
    model: &Path,
    contract: &ModelContract,
    options: &OrtOptions,
    device: Device,
) -> Result<Session, StemError> {
    let session = builder(options, device)?
        .commit_from_file(model)
        .map_err(ort_err)?;
    check_io(&session, contract)?;
    Ok(session)
}

/// The providers to register for `device`, most preferred first. CPU is always last: it runs the
/// operators a GPU provider does not support.
fn providers(
    device: Device,
    cpu: ep::ExecutionProviderDispatch,
) -> Vec<ep::ExecutionProviderDispatch> {
    match device {
        // `error_on_failure` or ort would carry on silently on CPU and report a GPU session.
        #[cfg(all(feature = "ep-cuda", target_os = "linux"))]
        Device::Cuda => vec![ep::CUDA::default().build().error_on_failure(), cpu],
        _ => vec![cpu],
    }
}

/// A session builder with `options` applied.
fn builder(options: &OrtOptions, device: Device) -> Result<SessionBuilder, StemError> {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads = options
        .threads
        .unwrap_or_else(default_threads)
        .clamp(1, cores);
    // The CPU provider only switches the arena; a GPU provider goes before it once wired.
    let cpu = ep::CPU::default()
        .with_arena_allocator(options.cpu_arena)
        .build();
    let builder = with_level(Session::builder().map_err(ort_err)?, options.optimization)?
        .with_intra_threads(threads)
        .map_err(ort_err)?
        .with_memory_pattern(options.memory_pattern)
        .map_err(ort_err)?
        .with_execution_providers(providers(device, cpu))
        .map_err(ort_err)?;
    if options.device_allocator_for_initializers {
        return builder
            .with_device_allocated_initializers()
            .map_err(ort_err);
    }
    Ok(builder)
}

fn with_level(
    builder: SessionBuilder,
    optimization: GraphOptimization,
) -> Result<SessionBuilder, StemError> {
    match builder.with_optimization_level(level(optimization)) {
        Ok(builder) => Ok(builder),
        // ONNX Runtime 1.19 and older have no layout level (ORT_ENABLE_LAYOUT, added in 1.20).
        Err(error) if optimization == GraphOptimization::Layout => {
            tracing::warn!("stems: ONNX Runtime lacks layout optimisation; using extended");
            error
                .recover()
                .with_optimization_level(GraphOptimizationLevel::Level2)
                .map_err(ort_err)
        }
        Err(error) => Err(ort_err(error)),
    }
}

fn level(optimization: GraphOptimization) -> GraphOptimizationLevel {
    match optimization {
        GraphOptimization::Off => GraphOptimizationLevel::Disable,
        GraphOptimization::Basic => GraphOptimizationLevel::Level1,
        GraphOptimization::Extended => GraphOptimizationLevel::Level2,
        GraphOptimization::Layout => GraphOptimizationLevel::Level3,
        GraphOptimization::All => GraphOptimizationLevel::All,
    }
}

/// The options every run goes through: the stop flag, and arena shrinking when asked for.
fn run_options(options: &OrtOptions) -> Result<RunOptions, StemError> {
    let mut run = RunOptions::new().map_err(ort_err)?;
    if options.cpu_arena && options.shrink_arena {
        run.set("memory.enable_memory_arena_shrinkage", "cpu:0")
            .map_err(ort_err)?;
    }
    Ok(run)
}

/// Checks the session's declared inputs and outputs against the contract, so a wrong name or shape
/// in the manifest is a precise load error rather than a failed or panicking run. Dimensions the
/// model leaves dynamic (`-1`) match anything; the mix input must be the only other input.
fn check_io(session: &Session, c: &ModelContract) -> Result<(), StemError> {
    let bins = c.n_fft / 2;
    let mut want_inputs: Vec<(&str, Vec<Option<usize>>)> = vec![(
        c.mix_input.as_str(),
        vec![Some(1), Some(2), Some(c.segment_samples)],
    )];
    if let Some(name) = &c.spec_input {
        want_inputs.push((name.as_str(), vec![Some(1), Some(4), Some(bins), None]));
    }
    let names = |outlets: &[ort::value::Outlet]| {
        outlets
            .iter()
            .map(|o| o.name().to_owned())
            .collect::<Vec<_>>()
            .join(", ")
    };
    for outlet in session.inputs() {
        if !want_inputs.iter().any(|(n, _)| *n == outlet.name()) {
            let wanted: Vec<&str> = want_inputs.iter().map(|(n, _)| *n).collect();
            return Err(StemError::Invalid(format!(
                "model input {:?} is not in the contract, which wants {wanted:?}",
                outlet.name(),
            )));
        }
    }
    for (name, want) in &want_inputs {
        let outlet = session
            .inputs()
            .iter()
            .find(|o| o.name() == *name)
            .ok_or_else(|| {
                StemError::Invalid(format!(
                    "model has no input {name:?} (inputs: {})",
                    names(session.inputs())
                ))
            })?;
        check_tensor("input", outlet, want)?;
    }

    let mut want_outputs: Vec<(&str, Vec<Option<usize>>)> = vec![(
        c.stems_output.as_str(),
        vec![Some(1), Some(4), Some(2), Some(c.segment_samples)],
    )];
    if let Some(name) = &c.spec_output {
        want_outputs.push((
            name.as_str(),
            vec![Some(1), Some(4), Some(4), Some(bins), None],
        ));
    }
    for (name, want) in &want_outputs {
        let outlet = session
            .outputs()
            .iter()
            .find(|o| o.name() == *name)
            .ok_or_else(|| {
                StemError::Invalid(format!(
                    "model has no output {name:?} (outputs: {})",
                    names(session.outputs())
                ))
            })?;
        check_tensor("output", outlet, want)?;
    }
    Ok(())
}

fn check_tensor(
    kind: &str,
    outlet: &ort::value::Outlet,
    want: &[Option<usize>],
) -> Result<(), StemError> {
    let name = outlet.name();
    let ValueType::Tensor { ty, shape, .. } = outlet.dtype() else {
        return Err(StemError::Invalid(format!(
            "model {kind} {name:?} is not a tensor"
        )));
    };
    if *ty != TensorElementType::Float32 {
        return Err(StemError::Invalid(format!(
            "model {kind} {name:?} is {ty:?}, the contract needs float32"
        )));
    }
    let dims_ok = shape.len() == want.len()
        && shape.iter().zip(want).all(|(&actual, w)| match w {
            Some(w) => actual < 0 || usize::try_from(actual).is_ok_and(|a| a == *w),
            None => true,
        });
    if !dims_ok {
        let shape_text: Vec<i64> = shape.iter().copied().collect();
        return Err(StemError::Invalid(format!(
            "model {kind} {name:?} has shape {shape_text:?}, the contract needs {want:?} (None is any)"
        )));
    }
    Ok(())
}

impl StemInference for OrtInference {
    fn rest(&mut self) {
        self.session = None;
    }

    fn run(
        &mut self,
        input: &SegmentInput<'_>,
        output: &mut SegmentOutput,
    ) -> Result<(), StemError> {
        let n = input.frames;
        let mix = TensorRef::from_array_view(([1i64, 2, n as i64], input.mix)).map_err(ort_err)?;
        let session = match &mut self.session {
            Some(session) => session,
            resting => resting.insert(open_session(
                &self.model,
                &self.contract,
                &self.options,
                self.device.used,
            )?),
        };
        let outputs = match (&self.contract.spec_input, input.spec) {
            (Some(name), Some(spec)) => {
                let bins = (self.contract.n_fft / 2) as i64;
                let frames = spec.len() as i64 / (4 * bins);
                let z =
                    TensorRef::from_array_view(([1i64, 4, bins, frames], spec)).map_err(ort_err)?;
                session.run_with_options(
                    ort::inputs![self.contract.mix_input.as_str() => mix, name.as_str() => z],
                    &self.stop.0,
                )
            }
            _ => session.run_with_options(
                ort::inputs![self.contract.mix_input.as_str() => mix],
                &self.stop.0,
            ),
        }
        .map_err(ort_err)?;

        let stems_name = self.contract.stems_output.as_str();
        let (_, stems) = outputs
            .get(stems_name)
            .ok_or_else(|| StemError::Invalid(format!("model produced no output {stems_name:?}")))?
            .try_extract_tensor::<f32>()
            .map_err(ort_err)?;
        output.stems.clear();
        output.stems.extend_from_slice(stems);
        output.spec = match &self.contract.spec_output {
            Some(name) => {
                let (_, spec) = outputs
                    .get(name.as_str())
                    .ok_or_else(|| {
                        StemError::Invalid(format!("model produced no output {name:?}"))
                    })?
                    .try_extract_tensor::<f32>()
                    .map_err(ort_err)?;
                let mut v = output.spec.take().unwrap_or_default();
                v.clear();
                v.extend_from_slice(spec);
                Some(v)
            }
            None => None,
        };
        Ok(())
    }

    fn stopper(&self) -> Option<Arc<dyn RunStop>> {
        Some(Arc::clone(&self.stop) as Arc<dyn RunStop>)
    }

    fn device_outcome(&self) -> Option<DeviceOutcome> {
        Some(self.device.clone())
    }
}
