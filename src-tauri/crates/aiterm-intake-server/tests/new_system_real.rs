#![cfg(unix)]
//! 真實 Claude Code 演練全新系統：只丟一份需求，從空的資料夾做到合併進主線。
//! 需要本機已登入的 `claude` 與 python3，預設不跑：
//!   cargo test -p aiterm-intake-server --test new_system_real -- --ignored --nocapture
use aiterm_intake_core::api::Role;
use aiterm_intake_core::config;
use aiterm_intake_server::testkit::TestServer;
use reqwest::Method;
use serde_json::json;
use std::process::Command;
use std::time::{Duration, Instant};

fn sh(dir: &std::path::Path, cmd: &str) -> String {
    let o = Command::new("sh").arg("-c").arg(cmd).current_dir(dir).output().unwrap();
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "需要真實的 Claude Code（已登入）"]
async fn one_requirement_file_becomes_a_working_new_system() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let (root, inbox) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    admin.request(Method::PUT, "/v1/runner", Some(json!({"claude_path": "claude", "max_concurrent": 4, "timeout_secs": 900, "max_turns": 60}))).await.unwrap();
    admin.request(Method::PUT, "/v1/board/new-projects/settings", Some(json!({"repo_root": root.path(), "drop_dir": inbox.path(), "reviewers": []}))).await.unwrap();
    std::fs::write(
        inbox.path().join("運費試算.md"),
        "# 運費試算\n\n一支命令列小工具，用 Python 3 標準函式庫，不要裝任何套件。\n\n- 執行 `python3 shipping.py <重量公斤> <地區>`，印出運費（只印一個整數）。\n- 地區：north 每公斤 20 元、south 每公斤 35 元。重量不滿一公斤以一公斤計。\n- 運費低於 60 元一律收 60 元。\n- 重量不是正數，或地區不認得：印出錯誤訊息到 stderr，結束碼 2。\n",
    )
    .unwrap();

    let started = Instant::now();
    let mut last = String::new();
    let (pid, dir) = loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(started.elapsed() < Duration::from_secs(2400), "等太久：{last}");
        let v = admin.request(Method::GET, "/v1/board/review", None).await.unwrap();
        let Some(o) = v["orders"].as_array().unwrap().first().cloned() else { continue };
        let now = format!("{} {}/{} {}", o["stage"], o["passed"], o["total"], o["problems"]);
        if now != last {
            println!("[{:>4}s] {} {now}", started.elapsed().as_secs(), o["title"]);
            last = now;
        }
        assert!(o["problems"].as_array().unwrap().is_empty(), "{}", o["problems"]);
        let id = o["id"].as_str().unwrap();
        if o["status"] == "done" {
            break sqlx::query_as::<_, (String, String)>("SELECT id, work_dir FROM projects WHERE name = '運費試算'").fetch_one(&srv.state().pools.server).await.unwrap();
        }
        if o["awaiting"].is_null() {
            continue;
        }
        let d = admin.request(Method::GET, &format!("/v1/board/orders/{id}"), None).await.unwrap();
        if o["awaiting"]["gate"] == "spec" {
            println!("--- 規格 ---\n{}\n--- 測試指令：{}", d["spec"].as_str().unwrap(), d["test_command"]);
            assert!(!d["test_command"].as_str().unwrap().is_empty(), "規格要提議測試指令");
        } else {
            println!("--- 測試 ---\n{}", d["test_report"].as_str().unwrap_or_default());
            assert!(d["test_report"].as_str().unwrap().contains("測試通過"));
        }
        admin.request(Method::POST, &format!("/v1/board/orders/{id}/decision"), Some(json!({"gate": o["awaiting"]["gate"], "sha": o["awaiting"]["sha"], "approve": true}))).await.unwrap();
    };
    let dir = std::path::Path::new(&dir);
    println!("--- 完成（{} 秒）---\n{}\n{}", started.elapsed().as_secs(), sh(dir, "git ls-files; cat README.md"), sh(dir, "git log --oneline"));
    for (args, want) in [("5 north", "100"), ("1.2 south", "70"), ("0.5 north", "60")] {
        assert_eq!(sh(dir, &format!("python3 shipping.py {args}")).trim(), want, "{args}");
    }
    assert_eq!(sh(dir, "python3 shipping.py 3 mars >/dev/null 2>&1; echo $?").trim(), "2");
    let cmd = config::load(&srv.state().pools.intake, &pid).await.verify_command;
    assert!(Command::new("sh").arg("-c").arg(&cmd).current_dir(dir).output().unwrap().status.success(), "主線上測試要通過：{cmd}");
}
