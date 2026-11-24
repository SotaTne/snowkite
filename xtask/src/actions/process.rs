use std::path::Path;
use std::process::Command;

pub fn run_cmd(program: &str, args: &[&str], cwd: Option<&Path>) -> Result<(), String> {
    run_cmd_env(program, args, cwd, &[])
}

pub fn run_cmd_env(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    envs: &[(&str, &str)],
) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "`{program} {}` failed (exit {:?}):\n{stdout}\n{stderr}",
            args.join(" "),
            output.status.code()
        ));
    }
    Ok(())
}
