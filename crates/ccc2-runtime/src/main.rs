//! ccc2 の実行基盤。取り込んだ herdr-core の CLI（serve / hold / connect など）をそのまま動かす。
fn main() {
    std::process::exit(herdr_core::cli::main());
}
