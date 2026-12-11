fn main() {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(qsafecoin::cli::run(&args, &mut std::io::stdout(), &stop));
}
