// SPDX-License-Identifier: MIT
use std::env;

/// Configure layout's process-wide Rayon pool before the first document is loaded.
pub fn configure_worker_pool(available_cpus: usize) {
    // Let Rayon handle explicit thread counts, including zero (automatic)
    // and its legacy environment variable. An embedder can also have
    // initialized the global pool already; build_global preserves that pool.
    let configured = ["RAYON_NUM_THREADS", "RAYON_RS_NUM_CPUS"]
        .iter()
        .any(|key| env::var(key).is_ok_and(|value| value.parse::<usize>().is_ok()));
    let mut pool = rayon::ThreadPoolBuilder::new().thread_name(|i| format!("oxreact-layout-{i}"));
    if !configured {
        pool = pool.num_threads(available_cpus.clamp(1, 4));
    }
    let _ = pool.build_global();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn process_worker_counts() {
        // A fresh process owns its global pool and environment.
        const CASE: &str = "OXREACT_TEST_LAYOUT_POOL";
        if let Ok(case) = env::var(CASE) {
            let (cpus, expected) = match case.as_str() {
                "one" => (1, 1),
                "two" => (2, 2),
                "four" => (4, 4),
                "many" | "invalid" => (32, 4),
                "override" | "legacy" => (32, 5),
                "existing" => {
                    rayon::ThreadPoolBuilder::new()
                        .num_threads(3)
                        .build_global()
                        .unwrap();
                    (32, 3)
                }
                _ => unreachable!(),
            };
            configure_worker_pool(cpus);
            assert_eq!(rayon::current_num_threads(), expected);
            return;
        }
        for case in [
            "one", "two", "four", "many", "invalid", "override", "legacy", "existing",
        ] {
            let mut child = Command::new(env::current_exe().unwrap());
            child
                .args(["--exact", "worker_pool::tests::process_worker_counts"])
                .env(CASE, case)
                .env_remove("RAYON_NUM_THREADS")
                .env_remove("RAYON_RS_NUM_CPUS");
            match case {
                "invalid" => {
                    child.env("RAYON_NUM_THREADS", "invalid");
                }
                "override" => {
                    child.env("RAYON_NUM_THREADS", "5");
                }
                "legacy" => {
                    child.env("RAYON_RS_NUM_CPUS", "5");
                }
                _ => {}
            }
            assert!(child.status().unwrap().success(), "{case}");
        }
    }
}
