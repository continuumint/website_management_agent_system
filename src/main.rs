//! `wms` binary root: clap parse → orchestrator dispatch. All command
//! behavior lives in the library so integration tests can drive the
//! exact CLI surface offline.

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("wms=warn")),
        )
        .with_target(false)
        .compact()
        .init();
    let parsed = wms::cli::parse(std::env::args_os());
    match wms::cli::run_parsed(parsed) {
        Ok(command) => {
            for line in command.output_lines() {
                println!("{line}");
            }
            std::process::exit(command.exit_code);
        }
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(error.exit_code());
        }
    }
}
