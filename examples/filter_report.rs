//! Paired analysis of guest measurements. Each workload writes 2 MiB per pass.
fn summarize(log: &str) -> Result<String, &'static str> {
    let rows: Vec<Vec<u64>> = log
        .lines()
        .filter_map(|line| line.strip_prefix("pass "))
        .map(|row| {
            row.split_whitespace()
                .map(str::parse)
                .collect::<Result<_, _>>()
        })
        .collect::<Result<_, _>>()
        .map_err(|_| "invalid counter")?;
    if !log.lines().last().is_some_and(|s| s.starts_with("PASS "))
        || rows.len() < 2
        || !rows.len().is_multiple_of(2)
    {
        return Err("incomplete trial");
    }
    let width = rows[0].len();
    if !(6..=8).contains(&width)
        || rows
            .iter()
            .enumerate()
            .any(|(i, r)| r.len() != width || r[0] != i as u64 || r[1] > 1 || r[2..].contains(&0))
        || rows.as_chunks::<2>().0.iter().any(|p| p[0][1] == p[1][1])
    {
        return Err("invalid pair");
    }
    let mut report = String::new();
    for (col, name) in [
        "buffered",
        "write-through",
        "unbuffered",
        "frequent sync",
        "256 KiB",
        "permuted",
        "combined",
    ]
    .iter()
    .enumerate()
    {
        if col >= width - 2 && *name != "combined" {
            continue;
        }
        let mut pairs = Vec::new();
        for pair in rows.as_chunks::<2>().0 {
            let mut time = [0.; 2];
            for r in pair {
                time[r[1] as usize] = if *name == "combined" {
                    r[2..]
                        .iter()
                        .copied()
                        .try_fold(0u64, u64::checked_add)
                        .ok_or("time overflow")?
                } else {
                    r[col + 2]
                } as f64;
            }
            pairs.push(time);
        }
        let bytes = 2.
            * if *name == "combined" {
                (width - 2) as f64
            } else {
                1.
            };
        let rate = |mode: usize| {
            bytes * 1e6 * pairs.len() as f64 / pairs.iter().map(|p| p[mode]).sum::<f64>()
        };
        let wins = pairs.iter().filter(|p| p[1] < p[0]).count();
        let delta = 100. * (rate(1) / rate(0) - 1.);
        let mut changes: Vec<_> = pairs.iter().map(|p| 100. * (p[0] / p[1] - 1.)).collect();
        changes.sort_by(f64::total_cmp);
        let mid = changes.len() / 2;
        let median = (changes[mid] + changes[(changes.len() - 1) / 2]) / 2.;
        report += &format!(
            "{name:15} {:.2} -> {:.2} MiB/s {delta:+.2}%  {wins}/{} faster, median paired {median:+.2}%\n",
            rate(0),
            rate(1),
            pairs.len()
        );
    }
    Ok(report)
}
fn main() {
    for path in std::env::args().skip(1) {
        let bytes = std::fs::read_to_string(&path).unwrap();
        println!("{path}\n{}", summarize(&bytes).unwrap());
    }
}
#[test]
fn rejects_bad_runs() {
    assert!(summarize("pass 0 0 1 1 1 1\npass 1 0 1 1 1 1\nPASS done").is_err());
    assert!(summarize("pass 0 0 1 1 1 1\npass 1 1 1 1 1 1").is_err());
    assert!(
        summarize("pass 0 1 1 1 1 1\npass 1 0 2 2 2 2\nPASS done")
            .unwrap()
            .contains("+100.00%")
    );
}

#[test]
fn archived_trials_pass_pair_checks() {
    for log in [
        include_str!("../lab/filter/results/v1.log"),
        include_str!("../lab/filter/results/v2.log"),
        include_str!("../lab/filter/results/v3.log"),
        include_str!("../lab/filter/results/v4.log"),
        include_str!("../lab/filter/results/v4-repeat.log"),
    ] {
        assert!(summarize(log).unwrap().contains("combined"));
    }
}
