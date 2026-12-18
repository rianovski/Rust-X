//! `rxc`: the Rust-X compiler driver.

use std::process::ExitCode;

const USAGE: &str = "usage: rxc <command> <file.rx>

commands:
  lex     print tokens
  parse   print the syntax tree and diagnostics
  check   report syntax, type and ownership errors
  modes   print the inferred parameter modes (read / write / own)";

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

fn mode_word(m: rx_ownership::Mode) -> &'static str {
    match m {
        rx_ownership::Mode::Read => "read",
        rx_ownership::Mode::Write => "write",
        rx_ownership::Mode::Own => "own",
    }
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
        "parse" | "check" | "modes" => {
            let p = rx_syntax::parse(&src);
            if cmd == "parse" {
                print!("{}", p.debug_tree());
            }
            for e in &p.errors {
                let (l, c) = line_col(&src, e.start);
                eprintln!("{path}:{l}:{c}: error: {}", e.message);
            }
            if !p.errors.is_empty() {
                return ExitCode::FAILURE;
            }
            if cmd == "parse" {
                return ExitCode::SUCCESS;
            }
            let typed = rx_types::check(&p);
            for d in &typed.diagnostics {
                let (l, c) = line_col(&src, d.offset);
                eprintln!("{path}:{l}:{c}: type error: {}", d.message);
            }
            let checked = rx_lower::check_typed(&p, &typed);
            if cmd == "modes" {
                for (name, params) in &checked.signatures {
                    let ps: Vec<String> = params
                        .iter()
                        .map(|(n, m)| format!("{} {n}", mode_word(*m)))
                        .collect();
                    println!("fn {name}({})", ps.join(", "));
                }
            }
            for d in &checked.diagnostics {
                let (l, c) = line_col(&src, d.offset);
                eprintln!("{path}:{l}:{c}: ownership error: {}", d.message);
            }
            if checked.diagnostics.is_empty() && typed.diagnostics.is_empty() {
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
