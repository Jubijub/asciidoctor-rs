//! The language server over the standard input and output.

use std::error::Error;

use asciidocrs_lsp::Session;
use lsp_server::{Connection, Message};

/// A language server for AsciiDoc, over the standard input and output: an editor starts it.
#[derive(clap::Parser)]
#[command(name = "asciidocrs-lsp", version, max_term_width = 100)]
struct Cli {
    /// Talk over the standard input and output (the only way; accepted as editors pass it)
    #[arg(long)]
    stdio: bool,
    /// Print the completion script of a shell
    #[arg(long, value_name = "SHELL")]
    completions: Option<clap_complete::Shell>,
}

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    asciidocrs_parser::with_large_stack(run_cli)
}

fn run_cli() -> Result<(), Box<dyn Error + Sync + Send>> {
    use clap::{CommandFactory, Parser};
    let cli = Cli::parse();
    if let Some(shell) = cli.completions {
        clap_complete::generate(
            shell,
            &mut Cli::command(),
            "asciidocrs-lsp",
            &mut std::io::stdout(),
        );
        return Ok(());
    }
    let (connection, io) = Connection::stdio();
    let (id, params) = connection.initialize_start()?;
    let (mut session, result) = Session::new(&params);
    connection.initialize_finish(id, result)?;
    for message in &connection.receiver {
        if let Message::Request(request) = &message
            && connection.handle_shutdown(request)?
        {
            break;
        }
        for answer in session.handle(message) {
            connection.sender.send(answer)?;
        }
    }
    // the writer thread ends with the last sender
    drop(connection);
    io.join()?;
    Ok(())
}
