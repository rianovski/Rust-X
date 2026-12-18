//! `rxc`: the Rust-X compiler driver.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: rxc <command> <file.rx> [-o <output>] [--release]

commands:
  lex        print tokens
  parse      print the syntax tree and diagnostics
  check      report syntax, type and ownership errors
  modes      print the inferred parameter modes (read / write / own)
  emit-llvm  print LLVM IR for the program
  build      compile to a native executable (needs clang)
  run        build, then run the executable";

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

fn build_and_maybe_run(
    run: bool,
    path: &str,
    output: Option<String>,
    release: bool,
    ll: &str,
) -> ExitCode {
    let out = PathBuf::from(output.unwrap_or_else(|| {
        let stem = Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("a.out")
            .to_string();
        if run {
            std::env::temp_dir()
                .join(format!("rxc-{}-{stem}", std::process::id()))
                .to_string_lossy()
                .into_owned()
        } else {
            stem
        }
    }));
    let opt = if release { "-O2" } else { "-O0" };
    if let Err(e) = rx_codegen_llvm::build_executable(ll, &out, opt) {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    if !run {
        return ExitCode::SUCCESS;
    }
    let status = std::process::Command::new(&out).status();
    let _ = std::fs::remove_file(&out);
    match status {
        Ok(s) => ExitCode::from(s.code().unwrap_or(1).clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("error: cannot run {}: {e}", out.display());
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut positional = Vec::new();
    let mut output: Option<String> = None;
    let mut release = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" => match it.next() {
                Some(o) => output = Some(o.clone()),
                None => {
                    eprintln!("error: `-o` needs a file name");
                    return ExitCode::from(2);
                }
            },
            "--release" => release = true,
            _ => positional.push(a.as_str()),
        }
    }
    let (cmd, path) = match positional.as_slice() {
        [cmd, path] => (*cmd, *path),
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
        "parse" | "check" | "modes" | "emit-llvm" | "build" | "run" => {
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
            if !(checked.diagnostics.is_empty() && typed.diagnostics.is_empty()) {
                return ExitCode::FAILURE;
            }
            if matches!(cmd, "check" | "modes") {
                return ExitCode::SUCCESS;
            }
            let module = match rx_coreir::lower(&p, &typed) {
                Ok(m) => m,
                Err(diags) => {
                    for d in &diags {
                        let (l, c) = line_col(&src, d.offset);
                        eprintln!("{path}:{l}:{c}: error: {}", d.message);
                    }
                    return ExitCode::FAILURE;
                }
            };
            let ll = rx_codegen_llvm::emit(&module);
            if cmd == "emit-llvm" {
                print!("{ll}");
                return ExitCode::SUCCESS;
            }
            build_and_maybe_run(cmd == "run", path, output, release, &ll)
        }
        _ => {
            eprintln!("unknown command `{cmd}`\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
