//! 成員管理 API：只有管理員能列出、發邀請碼、撤銷；撤銷後 token 立即失效；不能撤銷自己或最後一位管理員。
use aiterm_intake_core::api::Role;
use aiterm_intake_server::testkit::TestServer;
use reqwest::Method;
use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_admins_can_manage_members() {
    let srv = TestServer::start().await;
    let (admin, member) = (srv.paired("小華", Role::Admin).await, srv.paired("小明", Role::Member).await);
    assert!(member.request(Method::GET, "/v1/members", None).await.is_err(), "成員不能列出");
    assert!(member.request(Method::POST, "/v1/members/invite", Some(json!({"name": "新人", "role": "member"}))).await.is_err(), "成員不能發邀請碼");
    assert!(member.request(Method::DELETE, "/v1/members/whatever", None).await.is_err(), "成員不能撤銷");
    let list = admin.request(Method::GET, "/v1/members", None).await.unwrap();
    let names: Vec<&str> = list.as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"小華") && names.contains(&"小明"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invite_from_the_api_can_be_redeemed_and_revoking_cuts_the_token_off() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    let inv = admin.request(Method::POST, "/v1/members/invite", Some(json!({"name": "新人", "role": "member"}))).await.unwrap();
    let code = inv["code"].as_str().unwrap();
    assert!(inv["expires_at"].as_i64().unwrap() > 0);
    let p = aiterm_intake_client::pair::pair(&srv.addr(), code).await.expect("用 API 發的邀請碼可以配對");
    let newbie = aiterm_intake_client::api::Api::new(&srv.addr(), &p.token, Some(p.response.fingerprint)).unwrap();
    assert_eq!(newbie.request(Method::GET, "/v1/me", None).await.unwrap()["name"], "新人");

    let list: Value = admin.request(Method::GET, "/v1/members", None).await.unwrap();
    let id = list.as_array().unwrap().iter().find(|m| m["name"] == "新人").unwrap()["id"].as_str().unwrap().to_string();
    admin.request(Method::DELETE, &format!("/v1/members/{id}"), None).await.unwrap();
    assert!(newbie.request(Method::GET, "/v1/me", None).await.is_err(), "撤銷後 token 立即失效");
    let list: Value = admin.request(Method::GET, "/v1/members", None).await.unwrap();
    assert!(list.as_array().unwrap().iter().find(|m| m["name"] == "新人").unwrap()["revoked_at"].is_i64(), "列表仍看得到，標成已撤銷");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invites_validate_input_and_revocation_keeps_the_last_admin() {
    let srv = TestServer::start().await;
    let admin = srv.paired("小華", Role::Admin).await;
    for body in [json!({"name": "  ", "role": "member"}), json!({"name": "新人", "role": "owner"})] {
        assert!(admin.request(Method::POST, "/v1/members/invite", Some(body.clone())).await.is_err(), "{body} 要被擋下");
    }
    let me = admin.request(Method::GET, "/v1/me", None).await.unwrap();
    let my_id = me["id"].as_str().unwrap();
    let err = admin.request(Method::DELETE, &format!("/v1/members/{my_id}"), None).await.unwrap_err().to_string();
    assert!(err.contains("自己") || err.contains("管理員"), "不能撤銷自己：{err}");
    // 有第二位管理員時，仍不能撤銷自己（避免把自己鎖在外面）；但可以撤銷另一位管理員。
    let second = srv.paired("小美", Role::Admin).await;
    let second_id = second.request(Method::GET, "/v1/me", None).await.unwrap()["id"].as_str().unwrap().to_string();
    assert!(admin.request(Method::DELETE, &format!("/v1/members/{my_id}"), None).await.is_err());
    admin.request(Method::DELETE, &format!("/v1/members/{second_id}"), None).await.unwrap();
    assert!(admin.request(Method::DELETE, "/v1/members/不存在", None).await.is_err());
}
