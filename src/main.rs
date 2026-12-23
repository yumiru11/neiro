use clap::Parser;
use neiro::cli::{Cli, run_cli};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    match run_cli(cli).await {
        Ok(code) => std::process::ExitCode::from(code.clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("错误：{e}");
            let code = match &e {
                neiro::Error::Cancelled => 130,
                neiro::Error::AuthRequired(_) | neiro::Error::AuthExpired(_) => 2,
                neiro::Error::SsaRequired(_) => 4,
                _ => 1,
            };
            std::process::ExitCode::from(code)
        }
    }
}
