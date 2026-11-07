use std::time::Instant;
use zel_find::core::{query, Entry};
fn main() {
    let now = 2_000_000_000u64;
    let rows: Vec<_> = (0..300_000)
        .map(|i| {
            let ext = if i % 4 == 0 { "dwg" } else { "md" };
            let name = format!("方案-{i}.{ext}");
            let path = format!("D:\\Projects\\{}\\{name}", i % 100);
            Entry {
                lower: path.to_lowercase(),
                path,
                name,
                modified: now - i,
                dir: false,
                roman: String::new(),
                initials: String::new(),
            }
        })
        .collect();
    println!("Synthetic 300000 entries; 5 warmups; 20 samples; no UI/disk scan");
    for q in ["方案", ".dwg", "方案-299999", "不存在", "方案 .md"] {
        for _ in 0..5 {
            std::hint::black_box(query(&rows, q, 0, 0).unwrap());
        }
        let mut times = Vec::new();
        let mut found = 0;
        for _ in 0..20 {
            let start = Instant::now();
            let result = query(&rows, q, 0, 0).unwrap();
            found = result.0.len();
            std::hint::black_box(result);
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        println!(
            "{q}: median_ms={:.2} p95_ms={:.2} rows={found}",
            (times[9] + times[10]) / 2.0,
            times[18]
        );
    }
}
