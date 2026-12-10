use clap::Parser;

#[tokio::main]
async fn main() {
    // 預設 warn：被拒絕的 MCP 工具、寄送失敗等警告才看得到；`RUST_LOG` 仍可覆寫。
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if let Err(e) = aiterm_intake_server::cli::run(aiterm_intake_server::cli::Cli::parse()).await {
        eprintln!("錯誤：{e}");
        std::process::exit(1);
    }
}
