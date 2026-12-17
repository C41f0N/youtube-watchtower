use std::time::Duration;

use anyhow::anyhow;
use serde_json::json;
use watchtower_core::jobs::JobRunner;

#[tokio::test]
async fn job_lifecycle_success_error_duplicate_and_cancel() {
    let runner = JobRunner::new();
    assert!(!runner.any_running());

    // Successful job records progress and result.
    let started = runner
        .start("embed", json!({"batches": 2}), |_token, progress| async move {
            *progress.write().await = json!({"embedded": 3});
            tokio::time::sleep(Duration::from_millis(10)).await;
            Ok(json!({"embedded": 3}))
        })
        .unwrap();
    let _ = started;
    assert!(runner.is_running("embed"));
    assert!(runner.start("embed", json!({}), |_t, _p| async { Ok(json!({})) }).is_err());
    for _ in 0..100 {
        if !runner.is_running("embed") { break; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let snap = runner.snapshot();
    assert_eq!(snap["jobs"]["embed"]["last"]["status"], "done");
    assert_eq!(snap["jobs"]["embed"]["last"]["result"]["embedded"], 3);
    assert_eq!(snap["jobs"]["embed"]["last"]["progress"]["embedded"], 3);
    assert_eq!(snap["jobs"]["embed"]["running"], serde_json::Value::Null);

    // Error is captured without marking cancelled.
    runner
        .start("refresh", json!({}), |_t, _p| async { Err(anyhow!("rss boom")) })
        .unwrap();
    for _ in 0..100 {
        if !runner.is_running("refresh") { break; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let snap = runner.snapshot();
    assert_eq!(snap["jobs"]["refresh"]["last"]["status"], "error");
    assert_eq!(snap["jobs"]["refresh"]["last"]["error"], "rss boom");

    // Cooperative cancellation returns only after the job cleans up.
    runner
        .start("crawl", json!({"pages": 0}), |token, progress| async move {
            *progress.write().await = json!({"pages": 1});
            tokio::select! {
                _ = token.cancelled() => {
                    *progress.write().await = json!({"pages": 1, "released": 2});
                    Err(anyhow!("cancelled: released 2 leases"))
                }
                _ = tokio::time::sleep(Duration::from_secs(10)) => Ok(json!({})),
            }
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(runner.is_running("crawl"));
    assert!(runner.cancel(Some("crawl")).await);
    let snap = runner.snapshot();
    assert!(!runner.is_running("crawl"));
    assert_eq!(snap["jobs"]["crawl"]["last"]["status"], "cancelled");
    assert_eq!(snap["jobs"]["crawl"]["last"]["error"], serde_json::Value::Null);
    assert_eq!(snap["jobs"]["crawl"]["last"]["progress"]["released"], 2);
    assert!(!runner.cancel(Some("crawl")).await);

    // A cancelled name can be started again.
    runner
        .start("crawl", json!({}), |_t, _p| async { Ok(json!({"pages": 0})) })
        .unwrap();
    for _ in 0..100 {
        if !runner.is_running("crawl") { break; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(runner.snapshot()["jobs"]["crawl"]["last"]["status"], "done");

    // Cancel-all reports whether any active job was cancelled.
    runner
        .start("a", json!({}), |token, _p| async move {
            token.cancelled().await;
            Err::<serde_json::Value, _>(anyhow!("cancelled"))
        })
        .unwrap();
    assert!(runner.cancel(None).await);
}
