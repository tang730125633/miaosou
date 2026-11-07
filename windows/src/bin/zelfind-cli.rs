use std::{path::PathBuf, time::Instant};
use zel_find::core::{config_dir, roots, scan_with_exclusions, search};
fn main() {
    let mut args = std::env::args().skip(1);
    let mut term = String::new();
    let mut scope = Vec::new();
    let mut kind = 0;
    let mut days = 0;
    let mut sort = 0;
    let mut excluded = zel_find::settings::exclusions(&config_dir());
    while let Some(a) = args.next() {
        match a.as_str() {
            "--query" => term = args.next().expect("--query needs a value"),
            "--root" => scope.push(PathBuf::from(args.next().expect("--root needs a folder"))),
            "--folders" => kind = 1,
            "--exclude" => excluded.push(PathBuf::from(
                args.next().expect("--exclude needs a folder"),
            )),
            "--sort" => {
                sort = match args.next().as_deref() {
                    Some("recent") => 1,
                    Some("name") => 2,
                    Some("relevance") => 0,
                    _ => {
                        eprintln!("--sort: relevance | recent | name");
                        std::process::exit(2)
                    }
                }
            }
            "--days" => {
                days = args
                    .next()
                    .expect("--days needs a number")
                    .parse()
                    .expect("invalid days")
            }
            "--help" | "-h" => {
                println!("Zel Find CLI\nzelfind-cli --query \"Google Update .old\" --root \"C:\\Program Files (x86)\\Google\"\nOptions: --root can repeat; --folders; --days N. No --root uses configured folders. Full paths bypass scanning. --sort relevance|recent|name; --exclude folder; Chinese names support pinyin.");
                return;
            }
            _ => {
                eprintln!("Unknown argument: {a}");
                std::process::exit(2)
            }
        }
    }
    if scope.is_empty() {
        scope = roots();
    }
    let started = Instant::now();
    let (rows, skipped) = if zel_find::core::direct_path(&term).is_some() {
        (vec![], 0)
    } else {
        scan_with_exclusions(&scope, &excluded, |_| {})
    };
    let scan_ms = started.elapsed().as_millis();
    let start = Instant::now();
    match search(&rows, &term, kind, days, sort, None, || false) {
        Ok(result) => {
            let total = result.total;
            let entries = result.entries;
            let hint = zel_find::diagnostics::explain(
                &term, &entries, &scope, &excluded, false, kind, days,
            );
            if !hint.message.is_empty() {
                eprintln!("说明：{}", hint.message);
            }
            for e in entries {
                println!("{}\t{}", if e.dir { "DIR" } else { "FILE" }, e.path);
            }
            eprintln!(
                "matched={total} indexed={} skipped={skipped} scan_ms={scan_ms} query_ms={:.2}",
                rows.len(),
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}
