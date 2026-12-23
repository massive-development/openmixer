use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

/// Builds `examples/plugins/param-plugin-c` once per test process with a compatible C compiler.
/// Returns `None` when no C compiler is available, so platforms without one skip the C tests.
pub fn c_library() -> Option<PathBuf> {
    static BUILT: OnceLock<Option<PathBuf>> = OnceLock::new();
    BUILT.get_or_init(build_c_library).clone()
}

#[derive(Debug)]
struct Compiler {
    program: String,
    msvc: bool,
}

fn build_c_library() -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let source = root.join("examples/plugins/param-plugin-c/param_plugin.c");
    let include = root.join("crates/om-plugins/include");
    let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("param-plugin-c-{}", std::process::id()));
    std::fs::create_dir_all(&target_dir).expect("C plugin target dir");
    let path = target_dir.join(format!(
        "{}param_plugin_c{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    let Some(compiler) = find_compiler(&target_dir, &include) else {
        eprintln!("om-plugins: skipping C plugin tests (no compatible C compiler found)");
        return None;
    };
    let output = run_build(&compiler, &source, &include, &target_dir, &path)
        .unwrap_or_else(|e| panic!("cannot run C compiler `{}`: {e}", compiler.program));
    assert!(
        output.status.success(),
        "building the C example plugin with `{}` failed:\n{}",
        compiler.program,
        output_text(&output)
    );
    assert!(
        path.is_file(),
        "built C plugin not found at {}",
        path.display()
    );
    Some(path)
}

fn find_compiler(target_dir: &Path, include: &Path) -> Option<Compiler> {
    let candidates: Vec<String> = match std::env::var("CC").ok().filter(|v| !v.trim().is_empty()) {
        Some(cc) => vec![cc],
        None if cfg!(target_os = "windows") => ["cl", "clang-cl", "clang", "cc", "gcc"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        None => ["cc", "clang", "gcc"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
    };
    candidates.into_iter().find_map(|program| {
        let compiler = Compiler {
            program: program.clone(),
            msvc: is_msvc(&program),
        };
        compiler_works(&compiler, target_dir, include).then_some(compiler)
    })
}

fn compiler_works(compiler: &Compiler, target_dir: &Path, include: &Path) -> bool {
    let probe_source = target_dir.join("compiler_probe.c");
    let probe_lib = target_dir.join(format!(
        "{}compiler_probe{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    let _ = std::fs::remove_file(&probe_lib);
    if std::fs::write(
        &probe_source,
        "int openmixer_compiler_probe(void) { return 0; }\n",
    )
    .is_err()
    {
        return false;
    }
    let ok = run_build(compiler, &probe_source, include, target_dir, &probe_lib)
        .is_ok_and(|output| output.status.success() && probe_lib.is_file());
    let _ = std::fs::remove_file(&probe_source);
    let _ = std::fs::remove_file(&probe_lib);
    ok
}

fn is_msvc(program: &str) -> bool {
    let name = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
        .to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    name == "cl" || name == "clang-cl"
}

fn run_build(
    compiler: &Compiler,
    source: &Path,
    include: &Path,
    work_dir: &Path,
    output: &Path,
) -> std::io::Result<Output> {
    let mut cmd = Command::new(&compiler.program);
    cmd.current_dir(work_dir);
    if compiler.msvc {
        cmd.arg("/nologo")
            .arg("/O2")
            .arg("/W4")
            .arg("/WX")
            .arg("/std:c11")
            .arg("/LD")
            .arg(format!("/I{}", include.display()))
            .arg(source)
            .arg(format!("/Fe:{}", output.display()));
    } else {
        cmd.arg("-std=c11")
            .arg("-O2")
            .arg("-Wall")
            .arg("-Wextra")
            .arg("-Werror")
            .arg("-Wpedantic")
            .arg("-fPIC");
        if cfg!(target_os = "macos") {
            cmd.arg("-dynamiclib");
        } else {
            cmd.arg("-shared");
        }
        cmd.arg("-I").arg(include).arg(source);
        if cfg!(unix) {
            cmd.arg("-lm");
        }
        cmd.arg("-o").arg(output);
    }
    cmd.output()
}

fn output_text(output: &Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    text
}
