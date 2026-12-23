//! The memory a burst of plans used goes back to the system when the last of them ends. Alone in its
//! file, so no other test's memory is in the process it measures.
#![cfg(all(target_os = "linux", target_env = "gnu"))]

use optimizer::heap::Plans;

/// The memory this process holds, in MB.
fn held() -> usize {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
    statm.split(' ').nth(1).unwrap().parse::<usize>().unwrap() * 4096 / 1_000_000
}

/// 200 MB in small pieces, freed but for the last one: the allocator can't shrink the heap past it, so
/// it keeps the rest, as it does after a solve.
fn solved() -> Vec<u8> {
    let mut pieces: Vec<Vec<u8>> = (0..200_000).map(|_| vec![1u8; 1_000]).collect();
    pieces.pop().unwrap()
}

#[tokio::test]
async fn the_last_plan_to_end_gives_the_memory_back() {
    let plans = Plans::new(2);
    let first = plans.turn().await.unwrap();
    let second = plans.turn().await.unwrap();
    let before = held();
    let _kept = solved();
    assert!(held() > before + 150, "the allocator keeps what a solve freed: {} then {}", before, held());
    drop(first);
    assert!(held() > before + 150, "another plan is still running");
    drop(second);
    assert!(held() < before + 50, "{} MB before the plans, {} MB after", before, held());
}
