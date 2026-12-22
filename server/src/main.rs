//! `im_server` 可执行入口：解析监听地址并运行 IM 服务端。
//!
//! # `im_server` binary entry
//!
//! Parses the listen address and runs the IM server until terminated.

fn main() -> std::process::ExitCode {
    match im_server::run_main() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("im_server: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}
