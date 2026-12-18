//! `rxc`: the Rust-X compiler driver.

use std::process::ExitCode;

const USAGE: &str = "usage: rxc <command> <file.rx>

commands:
  lex     print tokens
  parse   print the syntax tree and diagnostics
  check   report syntax errors only";

fn line_col(src: &str, offset: usize) -> (usize, usize) {
    let before = &src[..offset.min(src.len())];
    let line = before.matches('\n').count() + 1;
    let col = before
        .rsplit('\n')
        .next()
        .map(|s| s.chars().count())
        .unwrap_or(0)
        + 1;
    (line, col)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, path) = match args.as_slice() {
        [cmd, path] => (cmd.as_str(), path.as_str()),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let src = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: cannot read {path}: {e}");
            return ExitCode::from(2);
        }
    };

    match cmd {
        "lex" => {
            for t in rx_lexer::tokenize(&src) {
                if !t.kind.is_trivia() {
                    println!("{:?} {:?} @{}..{}", t.kind, t.text(&src), t.start, t.end);
                }
            }
            ExitCode::SUCCESS
        }
        "parse" | "check" => {
            let p = rx_syntax::parse(&src);
            if cmd == "parse" {
                print!("{}", p.debug_tree());
            }
            for e in &p.errors {
                let (l, c) = line_col(&src, e.start);
                eprintln!("{path}:{l}:{c}: error: {}", e.message);
            }
            if p.errors.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        _ => {
            eprintln!("unknown command `{cmd}`\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
