fn main() -> std::process::ExitCode {
    burrata_daemon::cli::run(std::env::args().skip(1).collect())
}
