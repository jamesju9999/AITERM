//! 真實 Claude Code 演練工單：兩張工單同時改同一個函式，一張的規格先被退回，合併時真的會衝突。
//! 需要本機已登入的 `claude`，預設不跑：
//!   cargo test -p aiterm-intake-server --test orders_real -- --ignored --nocapture
#![cfg(unix)]
use aiterm_intake_client::api::Api;
use aiterm_intake_core::api::Role;
use aiterm_intake_core::board_store::{self as bs, NewAgent};
use aiterm_intake_core::config::{self, Config};
use aiterm_intake_server::testkit::TestServer;
use reqwest::Method;
use serde_json::{json, Value};
use std::process::Command;
use std::time::{Duration, Instant};

const APP: &str = "def price(amount):\n    return amount\n";
const TEST: &str = "import glob, runpy\nfrom shop import price\nassert price(100) in (100, 105, 90, 94.5), price(100)\nfor f in glob.glob('test_*.py'):\n    runpy.run_path(f, run_name='__main__')\nprint('全部通過')\n";

fn sh(dir: &std::path::Path, cmd: &str) -> String {
    let o = Command::new("sh").arg("-c").arg(cmd).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "{cmd}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

async fn get(api: &Api, id: &str) -> Value {
    api.request(Method::GET, &format!("/v1/board/orders/{id}"), None).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "需要真實的 Claude Code（已登入）"]
async fn two_real_orders_run_in_parallel_through_a_rejected_spec_and_a_real_conflict() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let pid = srv.project("工單演練").await;
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("shop.py"), APP).unwrap();
    std::fs::write(work.path().join("check.py"), TEST).unwrap();
    sh(work.path(), "printf '__pycache__/\\n' > .gitignore; git init -q -b main && git config user.email a@b.c && git config user.name t && git add -A && git commit -qm init");
    sqlx::query("UPDATE projects SET work_dir = ? WHERE id = ?").bind(work.path().to_string_lossy().to_string()).bind(&pid).execute(&srv.state().pools.server).await.unwrap();
    admin.request(Method::PUT, "/v1/runner", Some(json!({"claude_path": "claude", "max_concurrent": 4, "timeout_secs": 300, "max_turns": 30}))).await.unwrap();
    let pool = &srv.state().pools.intake;
    for (kind, name, spec) in [("coder", "規格師", true), ("coder", "工程師1", false), ("coder", "工程師2", false), ("reviewer", "審核者", false), ("orchestrator", "協調者", false)] {
        bs::create_agent(pool, NewAgent { project_id: &pid, kind, name, role: "", prompt_prefix: "", canvas_x: 0.0, canvas_y: 0.0, produces_spec: spec, model: Some("sonnet"), cli: "claude", created_by: "t" }).await.unwrap().unwrap();
    }
    config::save(pool, &pid, &Config { verify_command: "python3 check.py".into(), ..Config::default() }).await.unwrap();
    admin.request(Method::PUT, &format!("/v1/board/projects/{pid}/orchestration"), Some(json!({"enabled": true}))).await.unwrap();
    admin.request(Method::PUT, &format!("/v1/board/projects/{pid}/orders/settings"), Some(json!({"enabled": true}))).await.unwrap();

    let mut ids = vec![];
    for (title, req) in [
        ("加稅", "shop.py 的 price(amount) 要在金額上加 5% 稅：price(100) 等於 105。只有一個小改動，請拆成一個任務。"),
        ("打折", "shop.py 的 price(amount) 要打九折：price(100) 等於 90。只有一個小改動，請拆成一個任務。"),
    ] {
        let o = admin.request(Method::POST, &format!("/v1/board/projects/{pid}/orders"), Some(json!({"title": title, "requirement": req}))).await.unwrap();
        ids.push(o["id"].as_str().unwrap().to_string());
    }
    let started = Instant::now();
    let mut last = vec![String::new(); 2];
    let mut rejected = false;
    loop {
        // 編排由 server 自己的背景迴圈推進，這裡只扮演審核人。
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut finished = 0;
        for (i, id) in ids.iter().enumerate() {
            let v = get(&admin, id).await;
            let now = format!("{} {} {}", v["stage"], v["awaiting"], v["problems"]);
            if now != last[i] {
                println!("[{:>4}s] {} → {now}", started.elapsed().as_secs(), v["title"]);
                last[i] = now;
            }
            if v["stage"] == "done" {
                finished += 1;
                continue;
            }
            if !v["problems"].as_array().unwrap().is_empty() {
                let cards: Vec<String> = v["cards"].as_array().unwrap().iter().map(|c| format!("{} {} {} {}", c["title"], c["outcome"], c["verdict"], c["error_message"])).collect();
                panic!("卡住了：{}\n{}", v["problems"], cards.join("\n"));
            }
            let Some(gate) = v["awaiting"]["gate"].as_str() else { continue };
            // 第二張的規格先退回一次。
            let reject = gate == "spec" && i == 1 && !rejected;
            rejected |= reject;
            if gate == "spec" {
                println!("--- 規格 ---\n{}", v["spec"].as_str().unwrap());
            } else {
                println!("--- 測試 ---\n{}", v["test_report"].as_str().unwrap_or_default());
            }
            let body = json!({"gate": gate, "sha": v["awaiting"]["sha"], "approve": !reject, "reason": if reject { "規格要寫明：和其他改動同時存在時，先打折再加稅" } else { "" }});
            if let Err(e) = admin.request(Method::POST, &format!("/v1/board/orders/{id}/decision"), Some(body)).await {
                println!("（審核被擋下：{e}）");
            }
        }
        if finished == 2 {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(1500), "等太久");
    }
    println!("--- 完成 ---\n{}\n{}", sh(work.path(), "cat shop.py"), sh(work.path(), "git log --oneline --graph | head -40"));
    let conflicts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM board_cards WHERE card_kind = 'integrate' AND label = '解衝突'").fetch_one(pool).await.unwrap();
    println!("由 AI 解過衝突的整合卡：{conflicts}");
    assert!(rejected);
    assert_eq!(sh(work.path(), "python3 -c 'from shop import price; print(round(price(100), 2))'"), "94.5", "兩張工單的功能都要在");
    assert_eq!(sh(work.path(), "git branch --list 'order/*' 'agent-order/*'"), "", "分支都清掉");
}
