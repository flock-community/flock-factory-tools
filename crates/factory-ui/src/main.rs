use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use factory_ui::{Board, Roots, http};

/// The port of a bookmark. Another one is taken when it is in use.
const PORT: u16 = 4177;

/// Follow all your software factories on one local page: their queues, their runs and their specs.
///
/// It only reads what `factory` writes, and only this machine can open it.
#[derive(Parser)]
#[command(name = "factory-ui", version)]
struct Args {
    /// Product repositories to show [default: this one and the ones beside it that a factory works in].
    repos: Vec<PathBuf>,
    /// The port to listen on [default: 4177, or a free one when that is taken].
    #[arg(long)]
    port: Option<u16>,
}

fn main() -> ExitCode {
    match start(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("factory-ui: {message}");
            ExitCode::from(2)
        }
    }
}

fn start(args: Args) -> Result<(), String> {
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    let roots = Roots::new(&here, &args.repos)?;
    let listener = listen(args.port)?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    println!("http://127.0.0.1:{port}/");
    http::serve(&listener, port, Board::new(roots));
    Ok(())
}

fn listen(asked: Option<u16>) -> Result<TcpListener, String> {
    let bind = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port));
    let bound = match asked {
        Some(port) => bind(port),
        None => bind(PORT).or_else(|_| bind(0)),
    };
    bound.map_err(|e| format!("cannot listen on 127.0.0.1:{}: {e}", asked.unwrap_or(PORT)))
}
