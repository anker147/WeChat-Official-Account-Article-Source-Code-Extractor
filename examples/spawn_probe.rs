//! 探针：定位 FreeConsole 后 spawn 子进程报 os error 50 的根因。
//! 依次测试四种组合，结果写入 probe_spawn_result.txt。

use std::process::{Command, Stdio};

#[cfg(windows)]
fn free_console() {
    extern "system" {
        fn FreeConsole() -> i32;
    }
    unsafe {
        FreeConsole();
    }
}

fn try_spawn(name: &str, piped: bool) -> String {
    let exe = std::env::current_exe().unwrap();
    let _ = exe; // 用 cmd.exe /C exit 作为无害子进程
    let mut cmd = Command::new("cmd.exe");
    cmd.arg("/C").arg("exit");
    if piped {
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    match cmd.spawn() {
        Ok(_) => format!("{name}: OK\n"),
        Err(e) => format!("{name}: 失败 os {e}\n"),
    }
}

fn try_shellexecute(name: &str) -> String {
    match wx_article_extractor::update::shell_execute("cmd.exe", "/C exit") {
        Ok(()) => format!("{name}: OK\n"),
        Err(e) => format!("{name}: 失败 {e}\n"),
    }
}

fn main() {
    let mut report = String::new();
    report += &try_spawn("1) 未FreeConsole + 管道重定向", true);
    report += &try_spawn("2) 未FreeConsole + 无重定向", false);

    #[cfg(windows)]
    free_console();

    report += &try_spawn("3) FreeConsole后 + 管道重定向", true);
    report += &try_spawn("4) FreeConsole后 + 无重定向", false);
    #[cfg(windows)]
    {
        report += &try_shellexecute("5) FreeConsole后 + ShellExecuteW");
    }

    let _ = std::fs::write("probe_spawn_result.txt", &report);
    let _ = std::fs::write(
        &std::env::temp_dir().join("probe_spawn_result.txt"),
        &report,
    );
}
