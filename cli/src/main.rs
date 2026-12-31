//! Cargo harness for renderer diagnostics and archive tests.
//! The installed app starts in blood/src/main.blood.

fn main() -> impl std::process::Termination {
    whatsapp::recovery::run()
}
