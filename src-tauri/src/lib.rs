pub mod agent_transcript;
pub mod ai;
pub mod autosetup;
pub use aiterm_core::appimage_env;
pub mod bridge;
pub mod canvas_tool;
pub mod claude_activity;
pub mod chatgpt_web;
pub mod code_assistant;
pub mod computer;
pub mod api_docs;
pub mod architecture;
pub mod commands;
pub mod config;
pub mod db;
pub mod db_guard;
pub mod document_convert;
pub mod enterprise;
pub mod guard;
pub mod intake;
pub mod knowledge_base;
pub mod launch;
pub mod quit;
pub mod resident;
pub mod mail;
pub mod mcp;
pub mod mcp_server;
pub mod pty;
pub mod projects;
pub mod python_env;
pub mod secret;
pub mod share;
pub mod systems;
pub mod teams;
pub mod tasks;
pub mod terminal_tool;
pub mod telegram;
pub mod usage;
pub mod vcs;

use std::sync::Arc;
use tokio::sync::Mutex;

use ai::router::AiRouter;
use commands::{
    api_docs::{
        api_docs_auth_status, api_docs_detect, api_docs_extract,
        api_docs_fetch_tree, api_docs_login, api_docs_logout,
    },
    architecture::{
        arch_export_text, arch_load, arch_open_path, arch_qa_load, arch_qa_save, arch_read_file, arch_read_files, arch_save, arch_scan,
    },
    appimage::{appimage_integrate, appimage_integration_state, appimage_remove_integration},
    ai::{agent_chat, ai_abort, ai_chat, ai_chat_ctx, ai_complete, ai_query, AiAbortRegistry},
    bridge::{bridge_apply, bridge_set_config, bridge_status},
    openai_server::{
        openai_server_apply, openai_server_regenerate_key, openai_server_set_config,
        openai_server_status,
    },
    mcp_server::{mcp_tool_catalog, mcp_tool_server_apply, mcp_tool_server_set_config, mcp_tool_server_status},
    claude_notif::{claude_notif_enable_bell, claude_notif_needs_prompt},
    code_assistant::code_assistant_chat,
    knowledge_base::{
        kb_create_notebook, kb_list_notebooks, kb_delete_notebook, kb_sync_notebook, kb_chat, kb_open_document,
        kb_create_chat_session, kb_list_chat_sessions, kb_load_chat_session, kb_delete_chat_session,
        kb_list_embedding_models,
    },
    teams::{
        teams_get_config, teams_save_config, teams_status, teams_login, teams_logout,
        teams_list_teams, teams_list_channels, teams_sync,
    },
    config::{
        get_config, is_appimage_integration_declined, is_claude_notif_declined, is_onboarding_done,
        set_appimage_integration_declined, set_claude_notif_declined,
        set_default_tab, set_doc_convert_engine, set_execution_mode, set_max_agent_steps,
        set_onboarding_done, set_submit_shortcut, set_suggestion_accept_key,
    },
    enterprise::{
        enterprise_accept_task, enterprise_complete_task, enterprise_install_service,
        enterprise_on_complete, enterprise_register_device, enterprise_reject_task,
        enterprise_update_task_progress,
    },
    db::{
        db_add_connection, db_connect, db_disconnect, db_execute_query, db_get_table_schema,
        db_list_connections, db_list_schemas, db_list_tables, db_preview_table,
        db_remove_connection, db_test_connection, db_update_connection,
    },
    db_export::{
        db_check_import_file, db_export_connections, db_import_connections, db_preview_import,
    },
    design::{design_chat, design_list_sessions, design_load_session, design_start_session, design_update_draft, design_list_messages, design_advance_stage, design_save_file, design_delete_session},
    exec::agent_exec,
    loop_session::{loop_session_save, loop_session_list, loop_session_load, loop_session_delete, loop_session_clear_all, loop_project_pick_open, loop_project_pick_save},
    mail::{
        mail_add_account, mail_remove_account, mail_set_enabled, mail_list_accounts,
        mail_list_messages, mail_mark_read, mail_count_unread, mail_test_connection,
        mail_delete_message,
    },
    doc_convert::{document_convert, document_convert_pick_file},
    python_env::{
        python_env_status, python_env_ensure, python_env_reset, python_env_set_interpreter,
        python_env_set_index_url,
    },
    mcp::{
        list_mcp_servers, add_mcp_server, update_mcp_server, remove_mcp_server,
        get_mcp_tools, execute_mcp_tool, import_claude_desktop_mcp, set_mcp_enabled,
        install_mcp_package, McpManagerState,
    },
    provider::{
        add_provider, get_github_copilot_models, get_github_copilot_models_by_provider,
        get_google_ai_models, get_google_ai_models_by_provider,
        get_ollama_models, github_copilot_device_poll, github_copilot_device_start,
        list_providers, remove_provider, set_default_provider,
        test_provider, update_provider,
        anthropic_oauth_start, anthropic_oauth_complete, anthropic_oauth_logout,
        get_anthropic_oauth_models,
        google_oauth_login, google_oauth_logout, get_google_oauth_models,
        get_openrouter_models, get_openrouter_models_by_provider,
        get_xai_models, get_xai_models_by_provider,
        get_deepseek_models, get_deepseek_models_by_provider,
        get_kimi_models, get_kimi_models_by_provider,
        codex_oauth_login, codex_oauth_logout, get_codex_oauth_models,
        AnthropicOAuthState,
    },
    secret::{delete_api_key, has_api_key},
    share::{
        share_approve, share_deny, share_discover, share_kick, share_pending,
        share_revoke_control, share_start, share_status, share_stop, share_viewers,
    },
    share_viewer::{
        share_viewer_connect, share_viewer_disconnect, share_viewer_ready, share_viewer_resize, share_viewer_send,
        share_viewer_history_list, share_viewer_history_turn, share_viewer_upload_data,
        share_viewer_upload_path,
    },
    shell::open_url,
    projects::{
        projects_create, projects_export, projects_list, projects_open, projects_remove, projects_rename,
    },
    permanent_share::{
        permanent_share_bind, permanent_share_key, permanent_share_list, permanent_share_remove,
        permanent_share_rotate, permanent_share_save, permanent_share_set_port,
        permanent_share_take_opens, permanent_share_viewer_size,
    },
    remote_hosts::{
        remote_hosts_add, remote_hosts_list, remote_hosts_remove, remote_hosts_update,
    },
    reports::{reports_delete, reports_list, reports_read, reports_save},
    task_board_config::{codex_env_set, codex_env_status, codex_info, task_board_get_config, task_board_set_config},
    schedules::{schedules_delete, schedules_list, schedules_run_now, schedules_save, schedules_set_enabled},
    agents::{
        agents_list, agents_create, agents_update, agents_delete, agents_delete_all, agents_resolve, agents_login_done, agents_login_needed, agents_manual_pause_state, agents_set_manual_pause,
        agents_merge, agents_ask, agents_abort_merge, agents_verify_report, agents_accept_verification, tasks_assign_agent, agents_override_module, agents_retry_module, agents_check_repo, agents_relocate_repo, agents_check_tools, agents_add_claude_to_path, agents_set_db_skill, agents_set_systems, agents_db_queries, agents_get_references, agents_method_discussion_start, agents_method_discussion_read, agents_set_references, agents_list_skills, agents_read_skill, agents_missing_skills, agents_set_custom_skills, server_skills_list, server_skills_upload, server_skills_delete, agents_set_server_skills, server_db_conns_list, server_db_conn_share, server_db_conn_delete, server_db_conn_test, agents_set_server_db_skill, server_db_approvals, server_db_queries, server_db_decide, server_systems_list, server_system_share, server_system_share_session, server_system_delete, server_system_session_delete, agents_set_server_systems, server_sys_approvals, server_sys_decide, server_questions, server_question_answer, server_question_cancel, server_ask_settings, server_ask_settings_set, server_live_runs, server_live_login_start, server_live_login_cancel, server_live_open, server_live_send, server_live_start, server_live_close, agents_skill_uses, agents_reference_reads, agents_project_repo, agents_set_project_repo, agents_init_repo,
        agents_open_repo,
    },
    formations::{
        formations_state, formations_create, formations_save_as, formations_rename, formations_delete,
        formations_switch, formations_request_switch, formations_cancel_switch, agents_retired,
    },
    orders::{orders_settings_get, orders_settings_set, orders_list, orders_review, orders_new_systems_get, orders_new_systems_set, orders_new_system_create, orders_create, orders_get, orders_open_file, orders_diff, orders_decide, orders_retry, orders_move, orders_cancel},
    testing::{testing_overview, testing_call, testing_download, testing_import, testing_shot},
    questions::{questions_answer, questions_list},
    tasks::{
        tasks_list, tasks_token_usage, tasks_get_token_budget, tasks_set_token_budget, tasks_get_project_brief, tasks_set_project_brief, tasks_get_orchestration, tasks_set_orchestration, tasks_get_verify, tasks_set_verify, tasks_retry_verification, verify_deny_global_get, verify_deny_global_set, verify_deny_global_reset, verify_deny_project_get, verify_deny_project_set, tasks_approve_merge, tasks_list_notes, tasks_add_note, tasks_delete_note, tasks_list_fix_choices, tasks_choose_fix, tasks_create, tasks_update, tasks_move, tasks_stop, tasks_continue_chat, tasks_nudge, tasks_list_messages, tasks_delete,
        tasks_add_attachment, tasks_remove_attachment, tasks_clone, tasks_read_transcript,
        tasks_save_transcript, tasks_mark_done, tasks_used_dirs, tasks_used_labels,
        tasks_set_summary, tasks_set_label, tasks_archive, tasks_unarchive,
        tasks_abort_merge, tasks_archive_done, tasks_list_archived, tasks_merge_worktree,
    },
    updater::updater_supported,
    web::{web_fetch, web_search, npm_mcp_search},
    vcs::{
        pick_folder, vcs_add_connection, vcs_agent_abort_step, vcs_agent_step, vcs_check_overlap,
        vcs_detect_repo, vcs_finish_feature, vcs_get_block_info, vcs_get_default_branch,
        vcs_get_feature_diff, vcs_list_active_features, vcs_list_connections, vcs_merge_feature,
        vcs_query, vcs_remove_connection, vcs_start_feature, vcs_test_connection,
        vcs_update_connection, VcsAgentStepRegistry,
    },
};
use config::ConfigStore;
use db::{design::DesignDb, loop_sessions::LoopSessionDb, mail::MailDb, manager::DbManager, Db2SidecarState};
use enterprise::agent::EnterpriseTaskState;
use enterprise::task_runner::VcsCredentialManager;
use mail::manager::MailState;
use pty::commands::{
    detect_powershell7,
    pty_check_permission_denied, pty_close, pty_create, pty_elevate, pty_get_cwd,
    pty_get_recent_output, pty_get_shell_type,
    pty_list_dir, pty_read_file, pty_resize, pty_write, read_file_as_bytes, write_text_file,
    write_binary_file, write_pasted_file, list_drives,
};
use pty::PtyManager;
use secret::SecretStore;

/// Headless worker entry point — no Tauri GUI, just the enterprise agent loop.
pub fn run_headless() {
    let config = Arc::new(ConfigStore::new());
    let secrets = Arc::new(SecretStore::new());

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    rt.block_on(enterprise::headless::run_headless(config, secrets));
}

/// 工作看板的專案：先做一次性的舊資料搬遷，再把設定裡記錄的每個專案
/// 資料夾開起來。某個專案開不起來不擋住其他專案——`projects_list` 會把
/// 它的狀態回報給前端。
async fn load_projects(config: Arc<ConfigStore>) -> projects::ProjectRegistry {
    let reg = projects::ProjectRegistry::new();

    // 舊資料搬遷：只在第一次執行，複製而非搬移。
    match projects::migrate::migrate_legacy(&tasks::app_data_dir()).await {
        Ok(Some(dest)) => {
            let p = dest.to_string_lossy().into_owned();
            let _ = config.update(|cfg| {
                if !cfg.task_board.project_paths.contains(&p) {
                    cfg.task_board.project_paths.push(p);
                }
            });
        }
        Ok(None) => {}
        Err(e) => log::error!("legacy task migration failed: {e}"),
    }

    for path in config.get().task_board.project_paths {
        if let Err(e) = reg.open_folder(std::path::Path::new(&path)).await {
            log::warn!("open project {path}: {e}");
        }
    }
    reg
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 系統連線的 Playwright 代理要用桌面版自己的啟動方式（macOS 要經過登入 shell 才找得到使用者的 PATH）。
    aiterm_systems::launch::set_builder(|command, args| mcp::transport::build_command(command, args, &std::collections::HashMap::new()));
    let config = Arc::new(ConfigStore::new());
    let secrets = Arc::new(SecretStore::new());

    // 這 5 個資料庫彼此獨立、互不相依（各自開自己的連線、建自己的表）。
    // 原本用 5 個分開的 block_on 依序執行，等於白白疊加 5 次的開連線／
    // 建表延遲，而且整段都發生在 tauri::Builder 建立之前——app 連「開始
    // 建立視窗」都還沒開始。改成同一個 block_on 裡用 tokio::join! 平行跑。
    // 工作看板的專案（搬遷＋開啟每個專案的 tasks.db）也一起併進來。
    let (usage_store, design_db, loop_session_db, kb_db, mail_db, intake_db, project_registry) =
        tauri::async_runtime::block_on(async {
            tokio::join!(
                async {
                    let s = usage::UsageStore::new().await;
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs() as i64;
                    s.prune_expired(now).await;
                    s
                },
                DesignDb::new(),
                LoopSessionDb::new(),
                db::knowledge_base::KnowledgeBaseDb::new(),
                MailDb::new(),
                intake::IntakeDb::new(),
                load_projects(config.clone()),
            )
        });
    let usage_store = Arc::new(usage_store);

    let router = AiRouter::new(config.clone(), secrets.clone(), usage_store.clone());

    // McpManager 本身的建立不涉及 I/O（純記憶體），可以立刻建好、.manage()
    // 進去；真正連線每個設定好的 MCP 伺服器（connect_all，常常要 spawn
    // 子行程，可能很慢）挪到 .setup() 裡背景做——跟下面 bridge server／
    // MCP tool server 同一個模式（失敗只記 log，不擋 app 啟動）。
    // mcp_enabled 預設是 true，這一步原本是本函式最大宗的啟動延遲來源：
    // 只要設定裡有任何 MCP 伺服器，視窗要等它們全部連完才會出現。
    let mcp_manager: McpManagerState = Arc::new(tokio::sync::Mutex::new(mcp::McpManager::new()));
    let systems_state = Arc::new(systems::state::SystemsState::new(config.clone()));

    let sidecar_path = db::resolve_db2_sidecar_path();

    let builder = tauri::Builder::default();
    // single-instance 必須是第一個外掛（官方文件要求）。第二次啟動會把
    // argv 與 cwd 轉給這個實例，而不是另開一個行程。
    // debug build 不註冊：dev 與正式版共用 identifier（com.aiterm.app），
    // 若機器上已有裝好的 AITerm 在跑，`tauri:dev` 會靜默把 argv 交給它然後直接
    // 結束，什麼都不會出現（也就是「驗到的其實是舊二進位」的陷阱）。
    #[cfg(not(debug_assertions))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
        launch::on_second_instance(app, argv, cwd);
    }));
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        // 記住視窗大小/位置/是否最大化，下次啟動自動還原。存檔時機是
        // RunEvent::Exit（跟下面 mail::poller::stop_all 那個收尾用的是
        // 同一個事件），跟 v1.32.0 的關閉確認流程（quit.rs）天生相容：
        // 使用者在確認對話框按取消時 App 不會結束，Exit 不會觸發，狀態
        // 也就不會被提早存下去。見 docs/superpowers/specs/
        // 2026-09-22-window-size-persistence-design.md。
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(resident::shortcut_plugin())
        .plugin(resident::autostart_plugin())
        .plugin(
            tauri_plugin_log::Builder::default()
                .level(log::LevelFilter::Info)
                .build(),
        )
        // 必須在 Builder 上 manage、不能放進 .setup：single-instance 的 callback
        // 可能在 setup 跑完之前就被呼叫，那時 state 不存在會直接 panic。
        .manage(launch::LaunchQueue::default())
        .manage(autosetup::app::AutoSetupState::default())
        .manage(intake::live::LiveState::default())
        .manage(resident::TrayState::default())
        .manage(resident::TrayMenu::default())
        .manage(Arc::new(PtyManager::new()))
        .manage(config)
        .manage(secrets)
        .manage(Arc::new(canvas_tool::CanvasConfirm::default()))
        .manage(router)
        .manage(usage_store)
        .manage(Arc::new(usage::quota::cache::QuotaCache::new()))
        .manage(DbManager::new())
        .manage(design_db)
        .manage(loop_session_db)
        .manage(kb_db)
        .manage(mail_db)
        .manage(intake_db)
        .manage(std::sync::Arc::new(intake::remote::RemoteState::default()))
        .manage(intake::commands::ServerAiLogin::default())
        .manage(project_registry)
        .manage(tokio::sync::Mutex::new(MailState::new()))
        .manage(mail::manager::MailSyncSignals::new())
        .manage(Db2SidecarState::new(sidecar_path))
        .manage(Arc::new(Mutex::new(VcsCredentialManager::new())))
        .manage(VcsAgentStepRegistry::new())
        .manage(AiAbortRegistry::new())
        .manage(Arc::new(Mutex::new(EnterpriseTaskState::new())))
        .manage(tokio::sync::Mutex::new(telegram::TelegramState { active_task: None }))
        .manage(mcp_manager)
        .manage(AnthropicOAuthState::new())
        .manage(Arc::new(bridge::BridgeState::new()))
        .manage(Arc::new(bridge::openai_server::OpenAiServerState::new()))
        .manage(Arc::new(mcp_server::McpToolServerState::new()))
        .manage(systems_state)
        .manage(Arc::new(systems::endpoint::EndpointState::default()))
        .manage(Arc::new(share::ShareServerState::new()))
        .manage(Arc::new(share::viewer_manager::ViewerManager::new()))
        .setup(|app| {
            {
                // 系統連線：畫面事件送出，並在已有連線時啟動動態 MCP 端點。
                use tauri::{Emitter as _, Manager as _};
                let handle = app.handle().clone();
                let systems = handle.state::<Arc<systems::state::SystemsState>>().inner().clone();
                let h2 = handle.clone();
                systems.set_emitter(Arc::new(move |name, payload| {
                    let _ = h2.emit(name, payload);
                }));
                systems.set_secrets(handle.state::<Arc<SecretStore>>().inner().clone());
                {
                    // 定時任務：排程器與「現在執行」共用同一組狀態。
                    let config = handle.state::<Arc<ConfigStore>>().inner().clone();
                    let endpoint = handle.state::<Arc<systems::endpoint::EndpointState>>().inner().clone();
                    let h3 = handle.clone();
                    let ctx = Arc::new(systems::jobs::JobsCtx {
                        systems: systems.clone(),
                        config,
                        endpoint: Arc::new(move || endpoint.port().zip(endpoint.token())),
                        emit: Arc::new(move |name, payload| {
                            let _ = h3.emit(name, payload);
                        }),
                        work_dir: dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("AITERM").join("system-jobs"),
                        timeout: systems::jobs::RUN_TIMEOUT,
                        idle_needed: systems::desktop::presence::IDLE_NEEDED,
                        max_defer: systems::desktop::presence::MAX_DEFER,
                    });
                    let rt = Arc::new(systems::jobs::JobsRuntime::default());
                    app.manage(ctx.clone());
                    app.manage(rt.clone());
                    systems::jobs::spawn(rt, ctx);
                }
                tauri::async_runtime::spawn(async move {
                    let config = handle.state::<Arc<ConfigStore>>().inner().clone();
                    if config.get().system_connections.is_empty() {
                        return;
                    }
                    let endpoint = handle.state::<Arc<systems::endpoint::EndpointState>>().inner().clone();
                    let secrets = handle.state::<Arc<SecretStore>>().inner().clone();
                    let mcp = handle.state::<McpManagerState>().inner().clone();
                    if let Err(e) = commands::systems::ensure_endpoint(&endpoint, &systems, &secrets, &config, &mcp).await {
                        log::error!("systems 端點啟動失敗：{e}");
                    }
                });
            }
            {
                use tauri::{Emitter as _, Manager as _};
                let handle = app.handle().clone();
                let dir = dirs::data_dir()
                    .unwrap_or_else(std::env::temp_dir)
                    .join("AITERM")
                    .join("claude-activity");
                let emit: claude_activity::Emitter = Arc::new(move |sid, nodes| {
                    let _ = handle.emit(&format!("claude-activity://{sid}"), nodes);
                });
                let activity = claude_activity::ClaudeActivity::new(dir, emit);
                let _ = app.state::<Arc<share::ShareServerState>>().claude_logs.set(activity.logs.clone());
                {
                    // 永久分享：設定裡有連線的話，啟動就開始等人連進來。
                    let config = app.state::<Arc<ConfigStore>>().inner().clone();
                    let sizes = Arc::new(share::tauri_events::ViewerSizes::default());
                    let nudge = app.handle().clone();
                    let shares = Arc::new(share::permanent::PermanentShares::new(
                        config.clone(),
                        app.state::<Arc<SecretStore>>().inner().clone(),
                        app.state::<Arc<PtyManager>>().inner().clone(),
                        app.state::<Arc<share::ShareServerState>>().registry.clone(),
                        Arc::new(share::tauri_events::PermanentShareEvents {
                            app: app.handle().clone(),
                            sizes: sizes.clone(),
                            config,
                        }),
                        Box::new(move || {
                            let _ = nudge.emit("share://open-terminal", ());
                        }),
                    ));
                    let _ = shares.server.claude_logs.set(activity.logs.clone());
                    app.manage(sizes);
                    app.manage(shares.clone());
                    tauri::async_runtime::spawn(async move { shares.restore().await });
                }
                app.manage(activity.clone());
                app.manage(intake::approvals::question_bridge(app.handle().clone()));
                intake::runtime::install(app.handle(), &activity);
                intake::office::install(app.handle());
            }
            // macOS：Cmd+Q 換成會先問前端的自訂選單項目（見 quit.rs）。
            #[cfg(target_os = "macos")]
            quit::install_quit_menu(app)?;
            // 托盤、全域快捷鍵、自啟旗標（見 resident/mod.rs）；失敗只記 log。
            resident::setup(app.handle());
            // 電腦操作（GUI 控制／截圖）服務：MCP 工具與設定頁共用這一份。
            {
                computer::cleanup::spawn_startup_sweep();
                use computer::approval::TauriApprover;
                use tauri::Manager;
                let approver = Arc::new(TauriApprover::new(app.handle().clone()));
                #[cfg(target_os = "macos")]
                let backend: Arc<dyn computer::backend::Backend> = Arc::new(computer::macos::MacBackend);
                #[cfg(windows)]
                let backend: Arc<dyn computer::backend::Backend> = Arc::new(computer::windows::WindowsBackend);
                #[cfg(target_os = "linux")]
                let backend: Arc<dyn computer::backend::Backend> = if resident::portal::is_wayland() {
                    Arc::new(computer::linux_wayland::WaylandBackend::new(app.handle().clone()))
                } else {
                    Arc::new(computer::linux::LinuxBackend)
                };
                #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
                let backend: Arc<dyn computer::backend::Backend> = Arc::new(computer::backend::UnsupportedBackend);
                let cfg = app.state::<Arc<crate::config::ConfigStore>>().inner().clone();
                let service = Arc::new(computer::ComputerService::new(
                    backend,
                    approver.clone(),
                    cfg,
                    computer::audit::AuditLog::new(computer::audit::AuditLog::default_path()),
                    std::process::id() as i32,
                ));
                // 系統連線的桌面 App 類型借用同一份電腦操作服務（總開關、權限、審計都共用）。
                app.state::<Arc<systems::state::SystemsState>>().inner().set_computer(service.clone());
                app.manage(approver);
                app.manage(service);
            }
            // 冷啟動時帶進來的參數（`aiterm ~/proj`、`--working-directory=…`）。
            // 這裡雖然也會發事件，但此時 webview 可能還不存在，事件會被丟掉——
            // 沒關係，前端一掛載就會主動排空佇列。
            // 用 args_os + lossy：Linux 上參數可以不是合法 UTF-8，std::env::args() 會 panic。
            launch::enqueue_and_notify(
                app.handle(),
                launch::parse_args(
                    &std::env::args_os()
                        .map(|a| a.to_string_lossy().into_owned())
                        .collect::<Vec<_>>(),
                    std::env::current_dir().ok().as_deref(),
                ),
            );
            // Finder 右鍵「服務 → 在 AITerm 開啟」的接收端；要在事件迴圈開始前註冊，
            // 冷啟動時 macOS 送來的服務請求才接得到。
            #[cfg(target_os = "macos")]
            launch::service::register(app.handle());
            telegram::init(app.handle());
            mail::poller::init(app.handle());
            enterprise::agent::init(app.handle());
            commands::appimage::repair_integration_on_startup();

            // ChatGPT Web 供應商的傳輸層。這裡只是把 AppHandle 存起來——
            // webview 要到第一個請求進來時才建立。
            chatgpt_web::session::init(app.handle().clone());

            // MCP 伺服器連線：見上面 mcp_manager 建立處的說明，原本同步
            // connect_all 挪到這裡背景做，不擋視窗顯示。
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    use tauri::Manager;
                    let config = handle.state::<Arc<ConfigStore>>().inner().clone();
                    let cfg = config.get();
                    if !cfg.mcp_enabled {
                        return;
                    }
                    let manager = handle.state::<McpManagerState>().inner().clone();
                    let mut manager = manager.lock().await;
                    manager.connect_all(&cfg.mcp_servers).await;
                });
            }

            // 橋接 server：設定為 enabled 時隨 app 啟動。失敗只記 log 不擋啟動
            // ——埠被占用不該讓整個 app 起不來，設定頁會顯示錯誤。
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    use tauri::Manager;
                    let bridge = handle.state::<Arc<bridge::BridgeState>>().inner().clone();
                    let config = handle.state::<Arc<ConfigStore>>().inner().clone();
                    let secrets = handle.state::<Arc<SecretStore>>().inner().clone();
                    let cfg = config.get().claude_bridge;
                    if !cfg.enabled {
                        return;
                    }
                    let token = match secrets.get(bridge::auth::BRIDGE_TOKEN_KEY) {
                        Ok(Some(t)) if !t.is_empty() => t,
                        _ => {
                            let t = bridge::auth::generate_token();
                            if let Err(e) = secrets.set(bridge::auth::BRIDGE_TOKEN_KEY, &t) {
                                log::error!("bridge token 寫入 keychain 失敗：{e}");
                                return;
                            }
                            t
                        }
                    };
                    if let Err(e) = bridge.start(config, secrets, token, cfg.port).await {
                        log::error!("bridge server 啟動失敗：{e}");
                    }
                });
            }

            // OpenAI 相容 server：設定為 enabled 時隨 app 啟動。失敗只記 log，理由同橋接 server。
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    use tauri::Manager;
                    let server = handle
                        .state::<Arc<bridge::openai_server::OpenAiServerState>>()
                        .inner()
                        .clone();
                    let config = handle.state::<Arc<ConfigStore>>().inner().clone();
                    let secrets = handle.state::<Arc<SecretStore>>().inner().clone();
                    let cfg = config.get().openai_server;
                    if !cfg.enabled {
                        return;
                    }
                    let token = match secrets.get(bridge::auth::OPENAI_SERVER_TOKEN_KEY) {
                        Ok(Some(t)) if !t.is_empty() => t,
                        _ => {
                            let t = bridge::auth::generate_token();
                            if let Err(e) = secrets.set(bridge::auth::OPENAI_SERVER_TOKEN_KEY, &t) {
                                log::error!("openai-server API key 寫入 keychain 失敗：{e}");
                                return;
                            }
                            t
                        }
                    };
                    if let Err(e) = server.start(config, secrets, token, cfg.port, cfg.allow_lan).await {
                        log::error!("openai-server 啟動失敗：{e}");
                    }
                });
            }

            // MCP tool server：設定為 enabled 時隨 app 啟動。失敗只記 log 不擋啟動，
            // 理由同橋接 server——埠被占用不該讓整個 app 起不來。
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    use tauri::Manager;
                    let server = handle.state::<Arc<mcp_server::McpToolServerState>>().inner().clone();
                    let config = handle.state::<Arc<ConfigStore>>().inner().clone();
                    let secrets = handle.state::<Arc<SecretStore>>().inner().clone();
                    let pty_manager = handle.state::<Arc<PtyManager>>().inner().clone();
                    let cfg = config.get().mcp_tool_server;
                    if !cfg.enabled {
                        return;
                    }
                    let token = match secrets.get(mcp_server::MCP_TOOL_SERVER_TOKEN_KEY) {
                        Ok(Some(t)) if !t.is_empty() => t,
                        _ => {
                            let t = bridge::auth::generate_token();
                            if let Err(e) = secrets.set(mcp_server::MCP_TOOL_SERVER_TOKEN_KEY, &t) {
                                log::error!("mcp tool server token 寫入 keychain 失敗：{e}");
                                return;
                            }
                            t
                        }
                    };
                    if let Err(e) = server.start(config, secrets, token, cfg.port, Some(handle.clone()), pty_manager).await {
                        log::error!("mcp tool server 啟動失敗：{e}");
                    }
                });
            }

            // Task board scheduler: long-lived, dispatches queued cards to
            // `claude`; also runs a one-time recovery scan on start. The
            // returned handle is managed so tasks_move / tasks_stop can poke
            // it and abort running watches.
            {
                use tauri::Manager;
                let handle = app.handle().clone();
                let sched = tasks::scheduler::spawn(handle);
                app.manage(sched);
            }

            Ok(())
        })
        .on_menu_event(quit::on_menu_event)
        .invoke_handler(tauri::generate_handler![
            agent_transcript::agent_transcript_context,
            // 用量／配額
            commands::usage::usage_quota,
            commands::usage::usage_quota_all,
            commands::usage::usage_summary,
            // ChatGPT Web
            chatgpt_web::session::chatgpt_web_take,
            chatgpt_web::session::chatgpt_web_chunk,
            chatgpt_web::session::chatgpt_web_logged_in,
            chatgpt_web::session::chatgpt_web_login,
            chatgpt_web::session::chatgpt_web_models,
            // PTY
            detect_powershell7,
            pty_create,
            pty_write,
            pty_resize,
            pty_close,
            claude_activity::commands::claude_activity_snapshot,
            claude_activity::commands::claude_activity_tool_detail,
            claude_activity::commands::claude_history_list,
            claude_activity::commands::claude_history_turn,
            claude_activity::commands::claude_history_sessions,
            intake::commands::intake_remote_status,
            intake::commands::intake_remote_pair,
            intake::commands::intake_remote_disconnect,
            intake::commands::intake_remote_connections,
            intake::commands::intake_remote_switch,
            intake::commands::intake_remote_forget,
            intake::commands::intake_remote_claim,
            intake::commands::intake_server_runner_status,
            intake::commands::intake_server_runner_apply,
            intake::commands::intake_remote_merge,
            intake::commands::intake_board_map_get,
            intake::commands::intake_board_map_set,
            intake::commands::intake_board_claim,
            intake::commands::intake_board_release,
            intake::commands::intake_remote_refs_get,
            intake::commands::intake_remote_refs_set,
            intake::commands::intake_server_telegram_status,
            intake::commands::intake_server_project_create,
            intake::commands::intake_server_project_rename,
            intake::commands::intake_server_project_work_dir,
            intake::commands::intake_server_project_set_work_dir,
            intake::commands::intake_server_project_delete,
            intake::commands::intake_server_members,
            intake::commands::intake_server_member_invite,
            intake::commands::intake_server_member_revoke,
            intake::commands::intake_server_telegram_detect,
            intake::commands::intake_server_telegram_chats,
            intake::commands::intake_server_telegram_apply,
            intake::commands::intake_server_ai_status,
            intake::commands::intake_server_ai_login_start,
            intake::commands::intake_server_ai_login_complete,
            intake::commands::intake_server_ai_login_browser,
            intake::commands::intake_server_ai_logout,
            intake::commands::intake_server_ai_models,
            intake::commands::intake_server_ai_test,
            intake::commands::intake_server_ai_apply,
            intake::commands::intake_server_mail_status,
            intake::commands::intake_server_mail_apply,
            intake::commands::intake_get_config,
            intake::commands::intake_set_config,
            intake::commands::intake_integration,
            intake::commands::intake_mcp_servers,
            intake::commands::intake_mcp_server_upsert,
            intake::commands::intake_mcp_server_remove,
            intake::commands::intake_mcp_server_secrets,
            intake::commands::intake_line_status,
            intake::commands::intake_line_unknown,
            intake::commands::intake_line_forget_unknown,
            intake::commands::intake_line_set_credentials,
            intake::commands::intake_line_clear_credentials,
            intake::commands::intake_line_channels,
            intake::commands::intake_line_channel_add,
            intake::commands::intake_line_channel_rename,
            intake::commands::intake_line_channel_set_enabled,
            intake::commands::intake_line_channel_remove,
            intake::commands::intake_line_test_credentials,
            intake::commands::intake_line_image_test,
            intake::commands::intake_teams_status,
            intake::commands::intake_teams_bots,
            intake::commands::intake_teams_bot_add,
            intake::commands::intake_teams_bot_rename_enable,
            intake::commands::intake_teams_bot_remove,
            intake::commands::intake_teams_bot_package,
            intake::commands::intake_teams_set_credentials,
            intake::commands::intake_teams_clear_credentials,
            intake::commands::intake_teams_test,
            intake::commands::intake_teams_unknown,
            intake::commands::intake_teams_directory,
            intake::commands::intake_teams_members,
            intake::commands::intake_teams_forget_unknown,
            intake::commands::intake_held_clear,
            intake::commands::intake_held_counts,
            intake::commands::intake_senders_export,
            intake::commands::intake_senders_import_preview,
            intake::commands::intake_senders_import_apply,
            intake::commands::intake_teams_manifest,
            intake::commands::intake_teams_sync_status,
            intake::commands::intake_teams_sync_set_config,
            intake::commands::intake_teams_sync_login_start,
            intake::commands::intake_teams_sync_login_status,
            intake::commands::intake_teams_sync_logout,
            intake::commands::intake_teams_sync_channels,
            intake::commands::intake_teams_sync_sources,
            intake::commands::intake_teams_sync_put_source,
            intake::commands::intake_teams_sync_delete_source,
            intake::commands::intake_teams_sync_run,
            intake::commands::intake_teams_sync_attach,
            intake::commands::intake_line_export_status,
            intake::commands::intake_line_export_set_config,
            intake::commands::intake_line_export_run,
            intake::commands::intake_line_export_attach,
            intake::commands::intake_line_export_import,
            intake::commands::intake_qa_export_status,
            intake::commands::intake_qa_export_set_config,
            intake::commands::intake_qa_export_run,
            intake::commands::intake_qa_export_attach,
            intake::commands::intake_list,
            intake::commands::intake_count,
            intake::commands::intake_item,
            intake::commands::intake_server_retention_status,
            intake::commands::intake_server_retention_apply,
            autosetup::app::autosetup_start,
            autosetup::app::autosetup_status,
            autosetup::app::autosetup_resume,
            autosetup::app::autosetup_hand_over,
            autosetup::app::autosetup_preflight,
            autosetup::app::autosetup_check_url,
            autosetup::app::autosetup_take_over,
            autosetup::app::autosetup_hand_back,
            autosetup::app::autosetup_cancel,
            autosetup::app::autosetup_clear_browser,
            intake::commands::intake_senders,
            intake::commands::intake_upsert_sender,
            intake::commands::intake_set_sender_label,
            intake::commands::intake_check_folders,
            intake::commands::intake_delete_sender,
            intake::commands::intake_dropped,
            intake::commands::intake_approve,
            intake::commands::intake_reject,
            intake::commands::intake_delete,
            intake::commands::intake_projects,
            intake::commands::intake_refresh,
            intake::commands::intake_adopt_legacy,
            intake::commands::intake_assign,
            intake::commands::intake_copy_legacy_config,
            intake::commands::intake_update_draft,
            intake::commands::intake_send_reply,
            intake::commands::intake_tab_start,
            intake::commands::intake_tab_stop,
            intake::commands::intake_tabs,
            intake::commands::intake_tab_cd,
            intake::commands::intake_attachments,
            intake::commands::intake_attachment_data,
            intake::commands::intake_attachment_text,
            intake::commands::intake_reply_files,
            intake::commands::intake_reply_file_add,
            intake::commands::intake_reply_file_remove,
            intake::commands::intake_reply_file_data,
            pty_get_cwd,
            pty_get_recent_output,
            pty_get_shell_type,
            pty_check_permission_denied,
            pty_elevate,
            pty_list_dir,
            list_drives,
            pty_read_file,
            read_file_as_bytes,
            write_text_file,
            write_binary_file,
            write_pasted_file,
            // AI query
            ai_query,
            ai_abort,
            ai_chat_ctx,
            ai_complete,
            ai_chat,
            agent_chat,
            code_assistant_chat,
            agent_exec,
            // Knowledge Base
            kb_create_notebook,
            kb_list_embedding_models,
            teams_get_config,
            teams_save_config,
            teams_status,
            teams_login,
            teams_logout,
            teams_list_teams,
            teams_list_channels,
            teams_sync,
            kb_list_notebooks,
            kb_delete_notebook,
            kb_sync_notebook,
            kb_chat,
            kb_open_document,
            kb_create_chat_session,
            kb_list_chat_sessions,
            kb_load_chat_session,
            kb_delete_chat_session,
            // Mail
            mail_add_account,
            mail_remove_account,
            mail_set_enabled,
            mail_list_accounts,
            mail_list_messages,
            mail_mark_read,
            mail_count_unread,
            mail_test_connection,
            mail_delete_message,
            // Config
            get_config,
            set_execution_mode,
            set_max_agent_steps,
            is_onboarding_done,
            set_onboarding_done,
            is_appimage_integration_declined,
            set_appimage_integration_declined,
            is_claude_notif_declined,
            set_claude_notif_declined,
            claude_notif_needs_prompt,
            claude_notif_enable_bell,
            set_submit_shortcut,
            set_suggestion_accept_key,
            commands::config::set_global_hotkey,
            commands::config::set_keep_in_tray,
            commands::config::set_autostart,
            commands::config::hide_main_window_for_close,
            commands::config::show_main_window_after_task,
            commands::config::set_tray_labels,
            commands::computer::computer_status,
            commands::computer::computer_set_enabled,
            commands::computer::computer_revoke_app,
            commands::computer::computer_audit_tail,
            commands::computer::terminal_command_gate,
            commands::computer::computer_resolve_approval,
            commands::computer::computer_open_privacy_settings,
            set_doc_convert_engine,
            set_default_tab,
            // Provider management
            list_providers,
            add_provider,
            update_provider,
            remove_provider,
            set_default_provider,
            test_provider,
            get_ollama_models,
            github_copilot_device_start,
            github_copilot_device_poll,
            get_github_copilot_models,
            get_github_copilot_models_by_provider,
            get_google_ai_models,
            get_google_ai_models_by_provider,
            anthropic_oauth_start,
            anthropic_oauth_complete,
            anthropic_oauth_logout,
            get_anthropic_oauth_models,
            google_oauth_login,
            google_oauth_logout,
            get_google_oauth_models,
            codex_oauth_login,
            codex_oauth_logout,
            get_codex_oauth_models,
            get_openrouter_models,
            get_openrouter_models_by_provider,
            get_xai_models,
            get_xai_models_by_provider,
            get_deepseek_models,
            get_deepseek_models_by_provider,
            get_kimi_models,
            get_kimi_models_by_provider,
            // Secrets
            has_api_key,
            delete_api_key,
            // Claude Code bridge
            bridge_status,
            bridge_apply,
            bridge_set_config,
            // OpenAI-compatible server
            openai_server_status,
            openai_server_apply,
            openai_server_set_config,
            openai_server_regenerate_key,
            mcp_tool_server_status,
            mcp_tool_server_apply,
            mcp_tool_catalog,
            mcp_tool_server_set_config,
            // Remote terminal sharing
            share_start,
            share_stop,
            share_status,
            share_pending,
            share_approve,
            share_deny,
            share_viewers,
            share_discover,
            share_kick,
            share_revoke_control,
            share_viewer_connect,
            share_viewer_send,
            share_viewer_disconnect,
            share_viewer_resize,
            permanent_share_list,
            permanent_share_save,
            permanent_share_remove,
            permanent_share_rotate,
            permanent_share_set_port,
            permanent_share_key,
            permanent_share_bind,
            permanent_share_take_opens,
            permanent_share_viewer_size,
            share_viewer_ready,
            share_viewer_upload_data,
            share_viewer_history_list,
            share_viewer_history_turn,
            share_viewer_upload_path,
            commands::clipboard::clipboard_write_text,
            remote_hosts_list,
            remote_hosts_add,
            remote_hosts_update,
            remote_hosts_remove,
            // Shell
            open_url,
            updater_supported,
            appimage_integration_state,
            appimage_integrate,
            appimage_remove_integration,
            // Web
            web_search,
            web_fetch,
            npm_mcp_search,
            // Database
            db_list_connections,
            db_add_connection,
            db_update_connection,
            db_remove_connection,
            db_test_connection,
            db_connect,
            db_disconnect,
            db_list_schemas,
            db_list_tables,
            db_get_table_schema,
            db_preview_table,
            db_execute_query,
            db_check_import_file,
            db_export_connections,
            db_preview_import,
            db_import_connections,
            // Design Tab
            design_start_session,
            design_load_session,
            design_list_sessions,
            design_chat,
            design_update_draft,
            design_list_messages,
            design_advance_stage,
            design_save_file,
            design_delete_session,
            // Loop Sessions
            loop_session_save,
            loop_session_list,
            loop_session_load,
            loop_session_delete,
            loop_session_clear_all,
            loop_project_pick_open,
            loop_project_pick_save,
            // Enterprise
            enterprise_accept_task,
            enterprise_reject_task,
            enterprise_register_device,
            enterprise_update_task_progress,
            enterprise_complete_task,
            enterprise_on_complete,
            enterprise_install_service,
            // Telegram
            telegram::telegram_get_config,
            telegram::telegram_set_config,
            telegram::telegram_send_message,
            // VCS
            vcs_list_connections,
            vcs_add_connection,
            vcs_update_connection,
            vcs_remove_connection,
            vcs_test_connection,
            vcs_detect_repo,
            vcs_query,
            vcs_get_block_info,
            vcs_agent_step,
            vcs_agent_abort_step,
            vcs_list_active_features,
            vcs_check_overlap,
            vcs_get_default_branch,
            vcs_start_feature,
            vcs_finish_feature,
            vcs_get_feature_diff,
            vcs_merge_feature,
            pick_folder,
            // Document conversion (anydoc + MarkItDown)
            document_convert,
            document_convert_pick_file,
            // Python environment
            python_env_status,
            python_env_ensure,
            python_env_reset,
            python_env_set_interpreter,
            python_env_set_index_url,
            // MCP
            list_mcp_servers,
            add_mcp_server,
            commands::systems::systems_list,
            commands::systems::systems_save,
            commands::systems::systems_remove,
            commands::systems::systems_open_login,
            commands::mcp::canvas_confirm_decide,
            commands::systems::systems_login_get,
            commands::systems::systems_login_set,
            commands::systems::systems_status,
            commands::systems::systems_pending,
            commands::systems::systems_decide,
            commands::systems::systems_stop,
            commands::systems::systems_takeover,
            commands::systems::systems_handback,
            commands::systems::systems_audit,
            commands::systems::systems_retention_get,
            commands::systems::systems_retention_set,
            commands::systems::systems_recipes,
            commands::systems::systems_jobs,
            commands::systems::systems_job_save,
            commands::systems::systems_job_delete,
            commands::systems::systems_job_set_enabled,
            commands::systems::systems_job_run_now,
            commands::systems::systems_job_runs,
            commands::systems::systems_run_goal,
            commands::systems::systems_recipe_save_from_journal,
            commands::systems::systems_journal_discard,
            commands::systems::systems_recipe_run,
            commands::systems::systems_recipe_delete,
            commands::systems::systems_mcp_config,
            update_mcp_server,
            remove_mcp_server,
            get_mcp_tools,
            execute_mcp_tool,
            import_claude_desktop_mcp,
            set_mcp_enabled,
            install_mcp_package,
            // API Docs
            api_docs_detect,
            api_docs_fetch_tree,
            api_docs_extract,
            api_docs_login,
            api_docs_logout,
            api_docs_auth_status,
            arch_scan,
            arch_load,
            arch_save,
            arch_read_files,
            arch_read_file,
            arch_open_path,
            arch_qa_load,
            arch_qa_save,
            arch_export_text,
            // Task board
            task_board_get_config,
            task_board_set_config,
            codex_env_status,
            codex_env_set,
            codex_info,
            tasks_list,
            tasks_token_usage,
            tasks_get_token_budget,
            tasks_set_token_budget,
            tasks_get_project_brief,
            tasks_set_project_brief,
            orders_settings_get,
            orders_settings_set,
            orders_list,
            orders_review,
            testing_overview,
            testing_call,
            testing_download,
            testing_import,
            testing_shot,
            orders_create,
            orders_new_systems_get,
            orders_new_systems_set,
            orders_new_system_create,
            orders_get,
            orders_open_file,
            orders_diff,
            orders_decide,
            orders_retry,
            orders_move,
            orders_cancel,
            tasks_get_orchestration,
            tasks_set_orchestration,
            tasks_get_verify,
            tasks_set_verify,
            tasks_retry_verification,
            verify_deny_global_get,
            verify_deny_global_set,
            verify_deny_global_reset,
            verify_deny_project_get,
            verify_deny_project_set,
            tasks_approve_merge,
            tasks_list_notes,
            tasks_list_fix_choices,
            tasks_choose_fix,
            tasks_add_note,
            tasks_delete_note,
            tasks_create,
            tasks_update,
            tasks_move,
            tasks_stop,
            tasks_continue_chat,
            tasks_nudge,
            tasks_list_messages,
            tasks_mark_done,
            tasks_merge_worktree,
            tasks_abort_merge,
            tasks_delete,
            tasks_add_attachment,
            tasks_remove_attachment,
            tasks_clone,
            tasks_read_transcript,
            tasks_save_transcript,
            tasks_used_dirs,
            tasks_used_labels,
            tasks_set_summary,
            tasks_set_label,
            tasks_archive,
            tasks_unarchive,
            tasks_archive_done,
            tasks_list_archived,
            // Agent 協作
            schedules_list,
            schedules_save,
            schedules_delete,
            schedules_set_enabled,
            schedules_run_now,
            agents_list,
            agents_create,
            agents_update,
            agents_delete,
            agents_delete_all,
            formations_state,
            formations_create,
            formations_save_as,
            formations_rename,
            formations_delete,
            formations_switch,
            formations_request_switch,
            formations_cancel_switch,
            agents_retired,
            agents_resolve,
            agents_login_done,
            agents_login_needed,
            agents_manual_pause_state,
            agents_set_manual_pause,
            agents_merge,
            agents_abort_merge,
            agents_ask,
            agents_verify_report,
            agents_accept_verification,
            tasks_assign_agent,
            agents_override_module,
            agents_retry_module,
            agents_check_repo,
            agents_relocate_repo,
            agents_check_tools, agents_add_claude_to_path,
            agents_set_db_skill,
            agents_set_systems,
            agents_db_queries,
            agents_get_references,
            agents_method_discussion_start,
            agents_method_discussion_read,
            agents_set_references,
            agents_list_skills,
            agents_read_skill,
            agents_missing_skills,
            agents_set_custom_skills,
            server_skills_list,
            server_skills_upload,
            server_skills_delete,
            agents_set_server_skills,
            server_db_conns_list,
            server_db_conn_share,
            server_db_conn_delete,
            server_db_conn_test,
            agents_set_server_db_skill,
            server_db_approvals,
            server_db_queries,
            server_db_decide,
            server_questions,
            server_question_answer,
            server_question_cancel,
            server_ask_settings,
            server_ask_settings_set,
            server_systems_list,
            server_system_share,
            server_system_share_session,
            server_system_delete,
            server_system_session_delete,
            agents_set_server_systems,
            server_sys_approvals,
            server_sys_decide,
            server_live_runs,
            server_live_login_start,
            server_live_login_cancel,
            server_live_open,
            server_live_send,
            server_live_start,
            server_live_close,
            agents_skill_uses,
            agents_reference_reads,
            agents_project_repo,
            agents_set_project_repo,
            agents_init_repo,
            agents_open_repo,
            questions_list,
            questions_answer,
            // 專案
            projects_list,
            projects_create,
            projects_export,
            projects_open,
            projects_remove,
            projects_rename,
            // 工作報告
            reports_save,
            reports_list,
            reports_read,
            reports_delete,
            // 啟動請求（開資料夾／-e 指令）
            launch::take_launch_requests,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            launch::on_run_event(app_handle, &event);
            // Mail tasks are the one background task that holds an open,
            // authenticated socket essentially all the time: with IMAP IDLE
            // they park *inside* a live session rather than sleeping between
            // connections. Quitting without this hook abandons one session per
            // account with no LOGOUT, and a provider keeps an abandoned IDLE
            // session until its own autologout (~30 minutes for Gmail) while
            // capping concurrent connections per account (~15) — so a handful
            // of quick restarts, i.e. an ordinary debugging session, is enough
            // to lock the account out of IMAP entirely.
            //
            // `Exit` rather than `ExitRequested`: the latter can still be
            // cancelled, and doing the logout there would tear down live
            // connections for a quit that never happens.
            if let tauri::RunEvent::Exit = event {
                tauri::async_runtime::block_on(mail::poller::stop_all(app_handle));
            }
        });
}
