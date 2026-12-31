use neiro::cli::{init_language, parse_localized, run_cli};
use neiro::tf;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let lang = match init_language() {
        Ok(lang) => lang,
        // 语言尚未确定，诊断信息固定为英文（含中英语言名），不再添加本地化前缀。
        Err(e) => {
            eprintln!("{e}");
            return std::process::ExitCode::from(1);
        }
    };
    let cli = parse_localized(lang);
    match run_cli(cli).await {
        Ok(code) => std::process::ExitCode::from(code.clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("{}", tf!("main.error", "message" => e));
            let code = e.exit_code();
            std::process::ExitCode::from(code)
        }
    }
}
