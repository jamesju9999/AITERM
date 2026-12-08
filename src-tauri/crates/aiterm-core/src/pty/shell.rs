use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub envs: Vec<(String, String)>,
    /// 要從繼承環境中移除的變數名。
    pub env_removals: Vec<String>,
}

/// Return the first available shell on this platform.
pub fn default_shell() -> Option<ShellSpec> {
    #[cfg(windows)]
    {
        windows_default_shell()
    }
    #[cfg(not(windows))]
    {
        unix_default_shell()
    }
}

#[cfg(windows)]
fn windows_default_shell() -> Option<ShellSpec> {
    for candidate in ["pwsh.exe", "powershell.exe"] {
        if which_on_path(candidate).is_some() {
            return Some(inject_powershell_integration(PathBuf::from(candidate)));
        }
    }
    if which_on_path("cmd.exe").is_some() {
        return Some(inject_cmd_integration());
    }
    None
}

/// Where the PowerShell integration script lives.
///
/// Deliberately NOT the temp dir: Windows Defender flagged the resulting
/// spawn as `Trojan:Win32/Commando.A!ml` on a real machine — an ML false
/// positive on the classic malware shape of dot-sourcing a PowerShell script
/// out of `%TEMP%`. CreateProcessW then failed with "存取被拒 (os error 5)"
/// and every tab stuck at "initializing…" with no fallback. The script is
/// app-owned data rather than a scratch file anyway, so the app's own
/// local-data directory is both the more correct and the less suspicious
/// home for it. Falls back to the temp dir only if there's no data dir at
/// all, which beats failing to start a shell entirely.
/// 載入整合腳本的 `-Command` 字串。
///
/// **不能直接 dot-source `.ps1` 檔**（`. 'path.ps1'`）：全新的 Windows 11 上 Windows
/// PowerShell 5.1 的執行原則預設是 Restricted（所有 scope 都 Undefined），`.ps1` 檔會被擋掉，
/// 整合腳本整個沒載入——沒有 OSC 133（要靠畫面安靜 1.5 秒才結案，`dir` 平白多等 1.5 秒）、
/// 沒有 OSC 7000（5.1 警告徽章不會出現）。實機：`(Get-Command prompt).Definition`
/// 回的是內建預設提示字元。
///
/// 改成把檔案「讀成文字、建成 scriptblock 再 dot-source」：執行原則只管腳本檔的執行，
/// 不管這種做法，所以不必降低使用者的安全設定。也刻意不用 `-ExecutionPolicy Bypass` 或
/// `-EncodedCommand`：這兩個是惡意程式的典型命令列形狀，容易重演先前被 Defender
/// 誤判成 Trojan 的事。腳本仍放在 app 自己的資料夾，路徑裡的單引號要加倍跳脫。
pub(crate) fn powershell_launch_command(script_path: &std::path::Path) -> String {
    let path = script_path.display().to_string().replace('\'', "''");
    format!(". ([scriptblock]::Create([System.IO.File]::ReadAllText('{path}')))")
}

#[cfg(windows)]
fn powershell_integration_dir() -> PathBuf {
    dirs::data_local_dir()
        .map(|d| d.join("AITerm"))
        .unwrap_or_else(std::env::temp_dir)
        .join("shell_integration")
}

/// PowerShell 的 OSC 133 整合腳本內容。
///
/// 刻意放在 `#[cfg(windows)]` 外面：這段腳本原本連同它的測試都只有 Windows
/// 才編譯得到，於是在 macOS 開發機上改壞了不會有任何徵兆。常數化之後，
/// 內容本身在任何平台都測得到。
pub(crate) const POWERSHELL_INTEGRATION_SCRIPT: &str = r#"
# ── AITerm Shell Integration (PowerShell) ──
$global:__aiterm_orig_prompt = if (Test-Path Function:\prompt) { ${function:prompt} } else { $null }

function global:prompt {
    # Capture success/exit code FIRST — later statements would overwrite $?
    $wasSuccess = $?
    $origExit = $global:LASTEXITCODE
    $ec = if ($wasSuccess) { 0 } else { if ($origExit) { $origExit } else { 1 } }

    [Console]::Write("$([char]27)]133;D;$ec$([char]7)")
    [Console]::Write("$([char]27)]133;A$([char]7)")
    # Shell 身分。**每次提示字元都重送一次，不是載入時送一次**：前端的
    # OSC 處理器是在 setTermState 觸發的重新渲染之後才註冊的，只送一次的話
    # 只要註冊晚於 shell 啟動，這個事件就永遠遺失、徽章再也不會出現，而且
    # 是無聲失敗。每次重送讓它自動補上，順序誰先誰後都無所謂。
    [Console]::Write("$([char]27)]7000;shell=PowerShell;edition=$($PSVersionTable.PSEdition);version=$($PSVersionTable.PSVersion)$([char]7)")

    $renderedRaw = if ($global:__aiterm_orig_prompt) {
        & $global:__aiterm_orig_prompt
    } else {
        "PS $($executionContext.SessionState.Path.CurrentLocation)$('>' * ($nestedPromptLevel + 1)) "
    }
    # 少見情況：使用者原本的 prompt 函式若回傳多筆管線輸出（沒有用分號/換行抑制的
    # 多行輸出），直接字串插值會被 $OFS（預設一個空白）接起來，跟主控台原本逐行
    # 印出的樣子不一樣。用換行接回去，貼近原本會呈現的樣子。
    $rendered = $renderedRaw -join "`n"

    # Restore so user scripts are not affected by our prompt logic
    $global:LASTEXITCODE = $origExit

    # B marker: appended to the actual rendered prompt text, so it's
    # guaranteed to arrive AFTER the visible prompt characters — unlike A
    # (printed above), which fires before this function's return value is
    # ever echoed to the screen.
    # P marker：放在提示字元文字的最前面。A 是用 [Console]::Write 直接寫的，Windows
    # ConPTY 下它會比前面還沒畫出來的輸出文字更早到；P 跟文字同一條串流，保證排在
    # 前面所有輸出之後，前端靠它補讀結案當下還沒到齊的輸出尾段。
    "$([char]27)]133;P$([char]7)$rendered$([char]27)]133;B$([char]7)"
}

# C marker: PowerShell has no preexec-equivalent hook, so this overrides the
# Enter key itself. AcceptLine (or the user's own Enter binding, preserved
# below) runs FIRST — that's what produces the newline echo — and C is
# printed AFTER it, once the cursor has actually moved to the new line. This
# matches zsh/bash's ordering (preexec fires after the line editor's own
# newline echo), which recoverUntrackedCommand's cursor-position math in
# useTerminalBlocks.ts relies on being consistent across all three shells.
#
# Get-PSReadLineKeyHandler only accepts -Bound/-Unbound — NOT -Chord (that's
# only valid on Set-/Remove-PSReadLineKeyHandler). Passing -Chord here is a
# parameter-binding error that -ErrorAction SilentlyContinue does NOT
# suppress (it's a statement-level terminating error, not a cmdlet-internal
# one), so it would print visibly on every new tab and leave
# __aiterm_orig_enter_handler always $null, silently discarding any custom
# Enter binding the user actually had.
$global:__aiterm_orig_enter_handler = (Get-PSReadLineKeyHandler -Bound |
    Where-Object { $_.Key -eq "Enter" }).Function

Set-PSReadLineKeyHandler -Chord Enter -ScriptBlock {
    param($key, $arg)
    # .Function isn't guaranteed to be a real PSConsoleReadLine static method
    # name — a user with a custom -ScriptBlock Enter binding gets a
    # placeholder value back (typically "Unknown"), and invoking that
    # dynamically throws. Fall back to AcceptLine if the dynamic call fails,
    # so a custom binding degrades gracefully instead of crashing Enter.
    try {
        if ($global:__aiterm_orig_enter_handler -and
            $global:__aiterm_orig_enter_handler -ne "AcceptLine") {
            [Microsoft.PowerShell.PSConsoleReadLine]::($global:__aiterm_orig_enter_handler)($key, $arg)
        } else {
            [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine($key, $arg)
        }
    } catch {
        [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine($key, $arg)
    }
    [Console]::Write("$([char]27)]133;C$([char]7)")
}

# ── AITerm: Claude subagent 協作側欄 ──
# 使用者自己已有 claude 函式／別名就不覆蓋；沒有 AITERM_CLAUDE_SETTINGS／AITERM_CLAUDE_MCP 時原樣轉交。
if (($env:AITERM_CLAUDE_SETTINGS -or $env:AITERM_CLAUDE_MCP) -and -not (Get-Command claude -CommandType Function,Alias -ErrorAction SilentlyContinue)) {
    function global:claude {
        $real = Get-Command claude -CommandType Application,ExternalScript -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $real) { Write-Error "claude: command not found"; return }
        $hasSettings = $false
        $hasMcp = $false
        foreach ($a in $args) {
            if ($a -is [string] -and ($a -eq '--settings' -or $a -like '--settings=*')) { $hasSettings = $true }
            if ($a -is [string] -and ($a -eq '--mcp-config' -or $a -like '--mcp-config=*')) { $hasMcp = $true }
        }
        # 分頁登記給問題處理時才有 MCP 設定檔：檔案在才帶入。使用者自己帶了就不重複。
        $extra = @()
        if ($env:AITERM_CLAUDE_SETTINGS -and -not $hasSettings) { $extra += @('--settings', $env:AITERM_CLAUDE_SETTINGS) }
        if ($env:AITERM_CLAUDE_MCP -and -not $hasMcp -and (Test-Path -LiteralPath $env:AITERM_CLAUDE_MCP -PathType Leaf)) { $extra += @('--mcp-config', $env:AITERM_CLAUDE_MCP) }
        # 啟動／結束各送一個標記（OSC 7771）：問題收集靠它確定這個分頁裡真的有 Claude Code 在跑。
        [Console]::Write("$([char]27)]7771;claude=1$([char]7)")
        try {
            & $real.Source @extra @args
        } finally {
            [Console]::Write("$([char]27)]7771;claude=0$([char]7)")
        }
    }
}
"#;

/// Inject OSC 133 shell integration into PowerShell (pwsh.exe / powershell.exe).
///
/// Overrides the `prompt` function to emit D (command finished) and A (prompt start)
/// markers. The prompt runs after every command — including those sent programmatically
/// via PTY — so no preexec hook is needed. The exit code is captured from `$?` and
/// `$LASTEXITCODE`. The user's original prompt function is preserved and called inside
/// our wrapper.
#[cfg(windows)]
pub(crate) fn inject_powershell_integration(program: PathBuf) -> ShellSpec {
    let script_dir = powershell_integration_dir();
    let _ = std::fs::create_dir_all(&script_dir);
    let script_path = script_dir.join("shell_integration.ps1");

    let _ = std::fs::write(&script_path, POWERSHELL_INTEGRATION_SCRIPT);

    ShellSpec {
        program,
        // -NoExit keeps the session interactive; -Command runs AFTER the user's profile
        // loads, so our prompt wrapper overrides whatever the profile set.
        args: vec![
            "-NoExit".into(),
            "-Command".into(),
            powershell_launch_command(&script_path),
        ],
        envs: vec![
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
            ("PYTHONIOENCODING".into(), "utf-8".into()),
        ],
        env_removals: Vec::new(),
    }
}

/// Inject OSC 133 markers into cmd.exe via the PROMPT environment variable.
///
/// cmd.exe has no preexec/precmd hooks, so D is emitted unconditionally on every
/// prompt. The frontend ignores D when no block is running, so this is safe.
/// Exit codes cannot be embedded in cmd.exe's PROMPT, so D carries no exit code
/// (the frontend defaults to 0).
/// `$E` = ESC; `$E\` = ESC + backslash = ST (String Terminator for OSC).
#[cfg(windows)]
fn inject_cmd_integration() -> ShellSpec {
    ShellSpec {
        program: PathBuf::from("cmd.exe"),
        args: vec![],
        envs: vec![
            ("PROMPT".into(), "$E]133;D$E\\$E]133;A$E\\$P$G".into()),
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
            ("PYTHONIOENCODING".into(), "utf-8".into()),
        ],
        env_removals: Vec::new(),
    }
}

/// 提權 sidecar（`aiterm-elevated-host`）專用：依 shell variant 回傳一份
/// **已經注入 OSC 133 shell integration** 的 `ShellSpec`。
///
/// 這個 integration **不是可有可無的美化**，而是提權畫面能不能顯示的關鍵：
/// AITerm 的終端機不是把 PTY 位元組直接畫上去，而是靠 OSC 133 把輸出切成卡片
/// （見 `useTerminalBlocks.ts` 的 `registerOscHandler(133, ...)`）。沒有這些
/// 標記就不會有任何區塊，而沒有 running 中的區塊時輸出會被**靜默丟棄**（見
/// `TerminalView.tsx` 裡 `appendOutput` 那段註解）。實機上這表現成「提權後畫
/// 面完全沒反應」，即使 shell 一切正常、輸出也確實送達主行程。
///
/// 歷史教訓：pty11 曾因為誤判把這段拿掉（當時以為 `-EncodedCommand` 害 shell
/// 啞掉），實際上輸出一路都是好的，只是兩端的儀表都只記第一筆而看不出來。
/// 拿掉的正是讓畫面顯示的機制。要再動它之前，先確認 OSC 133 還有沒有送出去。
///
/// `-NoProfile`：提權 shell 不載入使用者設定檔。`%USERPROFILE%` 底下的設定檔
/// 是一般權限程式就能改寫的，讓提權 shell 自動載入它等於把系統管理員權限交給
/// 一份可被竄改的腳本——跟下面不落地成檔案是同一個理由。順帶也讓上面那個包
/// 裝原本 prompt 的邏輯單純化：提權 session 本來就不該繼承使用者的 prompt。
///
/// sidecar 以前是裸的 `CommandBuilder::new("powershell.exe")`，完全沒有注入
/// integration——於是提權 shell 不會回報指令開始／結束與 exit code，前端的
/// 指令卡片全部判讀錯誤（實機上表現成每張卡片都掛 `exit -1`，AI 還把它誤讀
/// 成「UAC 被取消」）。一般 session 走 `default_shell()` 早就注入了，提權這
/// 條路只是被漏掉。
///
/// 這裡不重用 `windows_default_shell()`：那個函式會去探測使用者偏好的 shell，
/// 而提權 session 的 variant 是呼叫端（主行程）已經決定好、並透過 argv 傳過
/// 來的，必須照著走，不能在 sidecar 裡重新決定一次。
///
/// **也刻意不重用 `inject_powershell_integration`**：那個版本把腳本寫成
/// `%LOCALAPPDATA%\...\shell_integration.ps1` 再叫 shell 去 dot-source 它。
/// 一般（非提權）session 這樣沒問題，但提權 session 這樣做會開出一條本機提
/// 權管道——那個路徑是「以該使用者身分執行的任何低權限程式」都能寫的，攻擊
/// 者只要改掉檔案內容，等使用者下一次按下提權、通過 UAC，被竄改的內容就會
/// 以系統管理員身分執行。這裡改用 `-EncodedCommand`（base64 的 UTF-16LE）把
/// 腳本內容直接放進命令列，全程不落地成檔案，就沒有可被竄改的中間產物。
/// cmd.exe 那條路本來就是走 `PROMPT` 環境變數、不碰檔案，維持原樣即可。
#[cfg(windows)]
pub fn elevated_shell_spec(variant: super::cd_parser::ShellVariant) -> ShellSpec {
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};

    match variant {
        super::cd_parser::ShellVariant::Pwsh => {
            let utf16le: Vec<u8> = POWERSHELL_INTEGRATION_SCRIPT
                .encode_utf16()
                .flat_map(|unit| unit.to_le_bytes())
                .collect();
            ShellSpec {
                program: PathBuf::from("powershell.exe"),
                args: vec![
                    "-NoProfile".into(),
                    "-NoExit".into(),
                    "-EncodedCommand".into(),
                    BASE64.encode(&utf16le),
                ],
                envs: vec![
                    ("TERM".into(), "xterm-256color".into()),
                    ("COLORTERM".into(), "truecolor".into()),
                    ("PYTHONIOENCODING".into(), "utf-8".into()),
                ],
                env_removals: Vec::new(),
            }
        }
        _ => inject_cmd_integration(),
    }
}

#[cfg(not(windows))]
pub fn unix_default_shell() -> Option<ShellSpec> {
    if let Ok(shell) = std::env::var("SHELL") {
        if !shell.is_empty() {
            let program = prefer_bash_over_sh(PathBuf::from(shell), std::path::Path::new("/bin/bash").exists());
            return Some(inject_shell_integration(program));
        }
    }
    for candidate in ["/bin/zsh", "/bin/bash", "/bin/sh"] {
        if std::path::Path::new(candidate).exists() {
            return Some(inject_shell_integration(PathBuf::from(candidate)));
        }
    }
    None
}

/// `$SHELL` 是裸的 `sh`（QNAP 等 NAS 常見，實際上多半是 bash 3.2）時，
/// `inject_shell_integration` 只認 zsh／bash，會整個跳過 OSC 133 注入——遠端 AI
/// agent 因此永遠等不到指令完成訊號。有 `/bin/bash` 就改用它：bash 以 `bash`
/// 之名啟動才不會進 POSIX 模式、才會吃 `--rcfile`。
#[cfg(not(windows))]
fn prefer_bash_over_sh(program: PathBuf, bash_exists: bool) -> PathBuf {
    if bash_exists && program.file_name().is_some_and(|n| n == "sh") {
        PathBuf::from("/bin/bash")
    } else {
        program
    }
}

/// 整合用的 rc 檔放在固定的暫存路徑，每開一個分頁（或每個平行的測試）都會重寫一次。
/// 直接 `fs::write` 會先截斷再寫入，另一個剛好在這時啟動的 shell 就會讀到空檔或半份檔案——
/// 使用者自己的 rc（別名、PATH）整個沒被載入。先寫成獨一無二的暫存檔再改名，讀的人只會看到舊的或新的完整檔案。
#[cfg(not(windows))]
fn write_atomically(path: &std::path::Path, content: &str) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!("tmp{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    if std::fs::write(&tmp, content).is_ok() && std::fs::rename(&tmp, path).is_err() {
        // 改名失敗：舊檔內容相同，留著用，清掉暫存檔。
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Setup OS-specific shell integration hooks for block reporting (OSC 133).
#[cfg(not(windows))]
pub(crate) fn inject_shell_integration(program: PathBuf) -> ShellSpec {
    let mut envs = vec![];
    let mut args = vec![];
    
    // For Zsh, override ZDOTDIR to inject our own startup files.
    if program.ends_with("zsh") {
        let temp_dir = std::env::temp_dir().join("aiterm_zsh");
        let _ = std::fs::create_dir_all(&temp_dir);

        // Preserve original ZDOTDIR so proxy files can source the real ones.
        if let Ok(orig) = std::env::var("ZDOTDIR") {
            envs.push(("AITERM_ORIG_ZDOTDIR".into(), orig));
        }

        // .zshenv — sources user's real .zshenv so PATH / env vars are correct.
        // zsh reads this for every invocation (interactive + non-interactive).
        let zshenv_content = r#"
# ── AITerm: proxy user's .zshenv ──
if [[ -n "$AITERM_ORIG_ZDOTDIR" && -f "$AITERM_ORIG_ZDOTDIR/.zshenv" ]]; then
  source "$AITERM_ORIG_ZDOTDIR/.zshenv"
elif [[ -f "$HOME/.zshenv" ]]; then
  source "$HOME/.zshenv"
fi
"#;
        write_atomically(&temp_dir.join(".zshenv"), zshenv_content);

        // .zprofile — sources user's real .zprofile (login shell init).
        let zprofile_content = r#"
# ── AITerm: proxy user's .zprofile ──
if [[ -n "$AITERM_ORIG_ZDOTDIR" && -f "$AITERM_ORIG_ZDOTDIR/.zprofile" ]]; then
  source "$AITERM_ORIG_ZDOTDIR/.zprofile"
elif [[ -f "$HOME/.zprofile" ]]; then
  source "$HOME/.zprofile"
fi
"#;
        write_atomically(&temp_dir.join(".zprofile"), zprofile_content);

        // .zshrc — sources user's real .zprofile first (since this is a non-login
        // interactive shell, zsh won't read .zprofile automatically; sourcing it
        // here ensures PATH entries like Homebrew are available), then .zshrc.
        // Uses add-zsh-hook so that oh-my-zsh / starship prompt hooks are preserved.
        // The guard variable __aiterm_cmd_running prevents the initial precmd
        // (which fires before any command is typed) from sending a false D marker.
        let zshrc_content = r#"
# ── AITerm: proxy user's .zshrc ──
# Source .zprofile first: this shell is interactive non-login, so zsh skips
# .zprofile normally. We source it explicitly so that Homebrew PATH (and
# other login-shell env setup) is available exactly as in a login shell.
if [[ -n "$AITERM_ORIG_ZDOTDIR" && -f "$AITERM_ORIG_ZDOTDIR/.zprofile" ]]; then
  source "$AITERM_ORIG_ZDOTDIR/.zprofile"
elif [[ -f "$HOME/.zprofile" ]]; then
  source "$HOME/.zprofile"
fi

if [[ -n "$AITERM_ORIG_ZDOTDIR" && -f "$AITERM_ORIG_ZDOTDIR/.zshrc" ]]; then
  source "$AITERM_ORIG_ZDOTDIR/.zshrc"
elif [[ -f "$HOME/.zshrc" ]]; then
  source "$HOME/.zshrc"
fi

# Disable prompt_sp to prevent an inverted % when we output OSC markers.
unsetopt prompt_sp 2>/dev/null || true

# ── AITerm Shell Integration (OSC 133) ──
# Use add-zsh-hook instead of overriding preexec/precmd directly so that
# oh-my-zsh, starship, and other prompt frameworks keep their own hooks.
autoload -Uz add-zsh-hook

__aiterm_cmd_running=0

__aiterm_preexec() {
  __aiterm_cmd_running=1
  printf '\x1b]133;C\x07'
}

__aiterm_precmd() {
  local ec=$?
  if [[ $__aiterm_cmd_running -eq 1 ]]; then
    __aiterm_cmd_running=0
    printf '\x1b]133;D;%s\x07' "$ec"
  fi
  printf '\x1b]133;A\x07'
  local b_marker=$'%{\e]133;B\a%}'
  if [[ "$PS1" != *"$b_marker"* ]]; then
    PS1="${PS1}${b_marker}"
  fi
}

add-zsh-hook preexec __aiterm_preexec
add-zsh-hook precmd __aiterm_precmd

# ── AITerm: Claude subagent 協作側欄 ──
# 在使用者 rc 之後才定義，所以函式一定贏過 PATH 上任何位置的 claude。
# 使用者自己已有 claude 別名／函式就不覆蓋（該分頁不會有側欄，但行為完全是他原本的）。
# 沒有 AITERM_CLAUDE_SETTINGS（例如 aiterm-host）時原樣轉交。
if (( ! ${+aliases[claude]} )) && (( ! ${+functions[claude]} )); then
  function __aiterm_claude_run {
    # 補上 --settings（協作側欄）與 --mcp-config（分頁登記給問題處理時才有檔案）。使用者自己帶了就不重複。
    local a __s=1 __m=1
    local -a __x=()
    for a in "$@"; do
      case "$a" in --settings|--settings=*) __s=0;; --mcp-config|--mcp-config=*) __m=0;; esac
    done
    if [[ $__s == 1 && -n "$AITERM_CLAUDE_SETTINGS" ]]; then __x+=(--settings "$AITERM_CLAUDE_SETTINGS"); fi
    if [[ $__m == 1 && -n "$AITERM_CLAUDE_MCP" && -f "$AITERM_CLAUDE_MCP" ]]; then __x+=(--mcp-config "$AITERM_CLAUDE_MCP"); fi
    command claude ${__x[@]+"${__x[@]}"} "$@"
  }
  # 啟動／結束各送一個標記（OSC 7771）：問題收集靠它確定這個分頁裡「真的有 Claude Code 在跑」，
  # 才敢把提問打進去——否則提問會被 shell 當指令執行。
  function claude {
    local __rc
    printf '\033]7771;claude=1\007'
    __aiterm_claude_run "$@"
    __rc=$?
    printf '\033]7771;claude=0\007'
    return $__rc
  }
fi
"#;
        write_atomically(&temp_dir.join(".zshrc"), zshrc_content);

        envs.push(("ZDOTDIR".into(), temp_dir.to_string_lossy().into_owned()));
    }
    // For Bash, inject via --rcfile
    else if program.ends_with("bash") {
        let temp_dir = std::env::temp_dir().join("aiterm_bash");
        let _ = std::fs::create_dir_all(&temp_dir);
        let rcfile = temp_dir.join(".bashrc");
        
        let bashrc_content = r#"
# Source the user's real bashrc
if [[ -f "$HOME/.bashrc" ]]; then
  source "$HOME/.bashrc"
fi

# ── AITerm Shell Integration ──
__aiterm_cmd_running=0
# 實測發現的 bug（真的跑一次互動式 bash 才會現形，字串比對測試看不出來）：
# DEBUG trap 會在 PROMPT_COMMAND 裡每一個用分號隔開的項目執行前都各自觸發一次，
# 不是只有使用者真正打的指令才會觸發。__aiterm_append_b_marker 是 PROMPT_COMMAND
# 的第二個項目，呼叫它本身也會讓 DEBUG trap 再次觸發——而這時候 __aiterm_cmd_running
# 才剛被 __aiterm_precmd（同一輪求值裡排在它前面）重設成 0，會被誤判成「有新指令
# 要執行」，在使用者還沒打任何字之前就先送出一個假的 C。這個旗標讓整段
# PROMPT_COMMAND 求值期間（含中間任何框架自己的項目）都豁免於 DEBUG trap。
# 初始為 1：rc 檔後半段（DEBUG trap 裝好之後）的每個指令也會觸發 DEBUG trap，
# 會在第一個提示字元之前送出假的 C，接著第一次 precmd 再送 D;0，
# 讓「第一個 C 就是啟動指令」的判斷把剛開好的分頁當成指令已結束。
# 第一輪 PROMPT_COMMAND 跑完時 __aiterm_append_b_marker 會把它設回 0。
__aiterm_in_precmd=1

__aiterm_preexec() {
  if [[ $__aiterm_in_precmd -eq 1 ]]; then
    return
  fi
  if [[ $__aiterm_cmd_running -eq 0 ]]; then
    __aiterm_cmd_running=1
    printf '\x1b]133;C\x07'
  fi
}
trap '__aiterm_preexec' DEBUG

__aiterm_precmd() {
  local ec=$?
  __aiterm_in_precmd=1
  if [[ $__aiterm_cmd_running -eq 1 ]]; then
    __aiterm_cmd_running=0
    printf '\x1b]133;D;%s\x07' "$ec"
  fi
  printf '\x1b]133;A\x07'
}

__aiterm_append_b_marker() {
  local b_marker=$'\[\e]133;B\a\]'
  if [[ "$PS1" != *"$b_marker"* ]]; then
    PS1="${PS1}${b_marker}"
  fi
  __aiterm_in_precmd=0
}

PROMPT_COMMAND="__aiterm_precmd${PROMPT_COMMAND:+;$PROMPT_COMMAND};__aiterm_append_b_marker"

# ── AITerm: Claude subagent 協作側欄 ──
# 在使用者 rc 之後才定義，所以函式一定贏過 PATH 上任何位置的 claude。
# 使用者自己已有 claude 別名／函式就不覆蓋；沒有 AITERM_CLAUDE_SETTINGS 時原樣轉交。
if ! alias claude >/dev/null 2>&1 && ! declare -F claude >/dev/null 2>&1; then
  function __aiterm_claude_run {
    # 補上 --settings（協作側欄）與 --mcp-config（分頁登記給問題處理時才有檔案）。使用者自己帶了就不重複。
    local a __s=1 __m=1
    local -a __x=()
    for a in "$@"; do
      case "$a" in --settings|--settings=*) __s=0;; --mcp-config|--mcp-config=*) __m=0;; esac
    done
    if [[ $__s == 1 && -n "$AITERM_CLAUDE_SETTINGS" ]]; then __x+=(--settings "$AITERM_CLAUDE_SETTINGS"); fi
    if [[ $__m == 1 && -n "$AITERM_CLAUDE_MCP" && -f "$AITERM_CLAUDE_MCP" ]]; then __x+=(--mcp-config "$AITERM_CLAUDE_MCP"); fi
    command claude ${__x[@]+"${__x[@]}"} "$@"
  }
  # 啟動／結束各送一個標記（OSC 7771）：問題收集靠它確定這個分頁裡「真的有 Claude Code 在跑」，
  # 才敢把提問打進去——否則提問會被 shell 當指令執行。
  function claude {
    local __rc
    printf '\033]7771;claude=1\007'
    __aiterm_claude_run "$@"
    __rc=$?
    printf '\033]7771;claude=0\007'
    return $__rc
  }
fi
"#;
        write_atomically(&rcfile, bashrc_content);
        args.push("--rcfile".into());
        args.push(rcfile.to_string_lossy().into_owned());
    }

    // Ensure color output works regardless of how AITerm was launched.
    // When launched as a .app from Dock/Finder, launchd does not set TERM,
    // so programs default to no-color output.
    envs.push(("TERM".into(), "xterm-256color".into()));
    envs.push(("COLORTERM".into(), "truecolor".into()));

    // Ensure UTF-8 locale so multi-byte characters (CJK, etc.) are not mangled.
    // Dock/Finder launches do not inherit the login-shell LANG; without it the
    // C locale is used, which replaces non-ASCII bytes with '?'.
    if std::env::var("LANG").unwrap_or_default().is_empty() {
        envs.push(("LANG".into(), "en_US.UTF-8".into()));
        envs.push(("LC_ALL".into(), "en_US.UTF-8".into()));
    }

    ShellSpec {
        program,
        args,
        envs,
        env_removals: Vec::new(),
    }
}

#[allow(dead_code)]
/// 回傳第一個確實存在、而且是檔案的候選路徑。
///
/// 從 `find_powershell7` 拆出來是為了可測性：組出候選清單的那一層讀的是
/// Windows 專屬環境變數，在別的平台一個路徑都產不出來，測不到東西。
fn first_existing(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.is_file()).cloned()
}

/// PowerShell 7 的常見安裝位置——**刻意不看 PATH**。
///
/// 這個函式存在的理由就是「PATH 裡找不到」：AITerm 行程的 PATH 在啟動那一
/// 刻就固定了，使用者裝完 PowerShell 7 之後若沒重開 AITerm，`which_on_path`
/// 永遠找不到它，於是退回 Windows PowerShell 5.1。實機上真的發生過，而且
/// 因為畫面上沒有任何地方顯示實際跑的是哪個 shell，查了很久才發現。
#[cfg(windows)]
fn powershell7_candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|d| PathBuf::from(d).join("PowerShell").join("7").join("pwsh.exe"))
        .collect();
    if let Some(d) = std::env::var_os("LOCALAPPDATA") {
        // Microsoft Store 版裝在這裡。
        out.push(
            PathBuf::from(d)
                .join("Microsoft")
                .join("WindowsApps")
                .join("pwsh.exe"),
        );
    }
    out
}

/// 已安裝、但這個行程的 PATH 找不到的 PowerShell 7。非 Windows 一律 `None`。
pub fn find_powershell7() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        first_existing(&powershell7_candidates())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn which_on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let full = dir.join(program);
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_shell_returns_something_on_supported_platforms() {
        // On CI/dev boxes we run this on, at least one of cmd.exe/bash/sh is available.
        let shell = default_shell();
        assert!(shell.is_some(), "expected a default shell on this platform");
    }

    #[cfg(not(windows))]
    #[test]
    fn bare_sh_is_upgraded_to_bash_only_when_bash_exists() {
        assert_eq!(prefer_bash_over_sh(PathBuf::from("/bin/sh"), true), PathBuf::from("/bin/bash"));
        assert_eq!(prefer_bash_over_sh(PathBuf::from("/bin/sh"), false), PathBuf::from("/bin/sh"));
        assert_eq!(prefer_bash_over_sh(PathBuf::from("/bin/zsh"), true), PathBuf::from("/bin/zsh"));
        assert_eq!(prefer_bash_over_sh(PathBuf::from("/opt/bin/fish"), true), PathBuf::from("/opt/bin/fish"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_default_shell_returns_exe_path() {
        let shell = default_shell().expect("shell present");
        let name = shell
            .program
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        assert!(
            matches!(name, "pwsh.exe" | "powershell.exe" | "cmd.exe"),
            "unexpected shell chosen: {name}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn powershell_integration_script_lives_outside_temp() {
        // Windows Defender flagged the whole spawn as
        // Trojan:Win32/Commando.A!ml on a real machine — an ML false
        // positive triggered by the classic malware shape of dot-sourcing a
        // PowerShell script out of %TEMP%. CreateProcessW then failed with
        // "存取被拒 (os error 5)" and every tab stuck at "initializing…".
        // The script is app-owned data, not a temp file, so it belongs in
        // the app's own local-data directory, which is a far less
        // suspicious location to launch from.
        let spec = inject_powershell_integration(PathBuf::from("pwsh.exe"));
        let launch_arg = spec.args.last().expect("script path is the -Command arg");
        let temp = std::env::temp_dir();

        assert!(
            !launch_arg.contains(&temp.to_string_lossy().to_string()),
            "shell integration must not be dot-sourced out of the temp dir \
             (AV heuristics flag that shape), got: {launch_arg}"
        );
        assert!(
            launch_arg.contains("shell_integration.ps1"),
            "expected the integration script to still be the thing sourced, got: {launch_arg}"
        );
    }

    #[test]
    fn powershell_launch_command_does_not_run_a_ps1_file_directly() {
        // 全新 Windows 11 的執行原則是 Restricted，直接 dot-source .ps1 會被擋、整合腳本沒載入。
        let cmd = powershell_launch_command(std::path::Path::new(r"C:\Users\O'Brien\AppData\Local\AITerm\shell_integration\shell_integration.ps1"));
        assert!(!cmd.starts_with(". 'C:"), "must not dot-source the file directly: {cmd}");
        assert!(cmd.contains("ReadAllText('C:\\Users\\O''Brien"), "path read as text, quote escaped: {cmd}");
        assert!(cmd.contains("[scriptblock]::Create"), "{cmd}");
        assert!(!cmd.contains("Bypass") && !cmd.contains("EncodedCommand"), "{cmd}");
    }

    #[test]
    fn first_existing_picks_the_first_candidate_that_is_a_real_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("nope").join("pwsh.exe");
        let present = dir.path().join("pwsh.exe");
        std::fs::write(&present, b"x").expect("write");

        // 順序很重要：不存在的排前面，才能分辨「往下找」與「回傳最後一個」。
        assert_eq!(
            first_existing(&[missing.clone(), present.clone()]),
            Some(present)
        );
        assert_eq!(first_existing(&[missing]), None);
        assert_eq!(first_existing(&[]), None);
    }

    #[test]
    fn first_existing_ignores_a_directory_with_the_right_name() {
        // pwsh.exe 若剛好是個同名資料夾，不該被當成找到了執行檔。
        let dir = tempfile::tempdir().expect("tempdir");
        let as_dir = dir.path().join("pwsh.exe");
        std::fs::create_dir(&as_dir).expect("mkdir");
        assert_eq!(first_existing(&[as_dir]), None);
    }

    #[test]
    fn powershell_integration_reports_shell_identity_via_osc_7000() {
        assert!(
            POWERSHELL_INTEGRATION_SCRIPT.contains(
                r#"]7000;shell=PowerShell;edition=$($PSVersionTable.PSEdition);version=$($PSVersionTable.PSVersion)"#
            ),
            "expected the script to report its own edition/version — \
             前端靠這個分辨 Windows PowerShell 5.1（Desktop）與 PowerShell 7（Core）"
        );
    }

    #[test]
    fn shell_identity_is_resent_on_every_prompt_not_once_at_load() {
        // 這條測試存在的理由是一個這個 repo 踩過兩次的 race：前端的 OSC
        // 處理器要等 setTermState 觸發重新渲染之後才註冊，只在腳本載入時送
        // 一次的話，只要註冊晚於 shell 啟動，身分就永遠遺失、徽章再也不會
        // 出現，而且沒有任何錯誤訊息。綁在 prompt 函式裡每次重送才是自癒的。
        //
        // 用「緊接在 A 標記之後」來釘住位置：A 標記本身就在 prompt 函式內，
        // 所以只要這兩行相鄰，身分回報就一定也在 prompt 函式內。
        let a_marker = r#"[Console]::Write("$([char]27)]133;A$([char]7)")"#;
        let identity = r#"[Console]::Write("$([char]27)]7000;shell=PowerShell"#;
        let after_a = POWERSHELL_INTEGRATION_SCRIPT
            .split_once(a_marker)
            .expect("A marker should be in the script")
            .1;

        assert!(
            after_a.trim_start().starts_with("# Shell 身分")
                || after_a.trim_start().starts_with(identity),
            "身分回報必須緊接在 A 標記之後（也就是在 prompt 函式內），才會每次\
             提示字元都重送。搬到函式外＝只送一次＝會遇到註冊時序 race。\
             實際接在 A 之後的是：{:?}",
            &after_a.trim_start()[..80.min(after_a.trim_start().len())]
        );
        assert!(
            after_a.contains(identity),
            "expected the identity write to follow the A marker inside prompt"
        );
    }

    #[test]
    fn powershell_integration_emits_c_via_enter_override_and_b_after_rendered_prompt() {
        let content = POWERSHELL_INTEGRATION_SCRIPT;

        assert!(
            content.contains(r#"(Get-PSReadLineKeyHandler -Bound |"#),
            "expected the correct Get-PSReadLineKeyHandler usage (-Bound, no -Chord — \
             -Chord is only valid on Set-/Remove-PSReadLineKeyHandler, using it on Get- \
             is a parameter-binding error that prints visibly on every new tab and isn't \
             suppressed by -ErrorAction)"
        );
        assert!(
            content.contains(r#"Where-Object { $_.Key -eq "Enter" }).Function"#),
            "expected the Enter handler lookup to filter the bound-keys list down to Enter"
        );
        assert!(
            content.contains("Set-PSReadLineKeyHandler -Chord Enter"),
            "expected an Enter key handler override to emit the C marker"
        );
        assert!(
            content.contains("    try {"),
            "expected the dynamic method-name invocation to be guarded by try/catch — a \
             custom Enter -ScriptBlock binding makes .Function return a non-method \
             placeholder, and calling that without a catch crashes Enter handling entirely"
        );
        assert!(
            content.contains(r#"[Console]::Write("$([char]27)]133;C$([char]7)")"#),
            "expected the Enter override to emit the C marker after AcceptLine runs"
        );
        assert!(
            content.contains(r#"$rendered = $renderedRaw -join "`n""#),
            "expected renderedRaw to be joined with newlines rather than left for $OFS \
             (default: a single space) to silently mangle a multi-line custom prompt"
        );
        assert!(
            content.contains(r#""$([char]27)]133;P$([char]7)$rendered$([char]27)]133;B$([char]7)""#),
            "expected the prompt function to put a P marker before and a B marker after the \
             rendered prompt text (P rides the text stream so it can't overtake still-pending \
             command output under Windows ConPTY)"
        );
    }

    #[test]
    fn which_on_path_finds_nothing_for_garbage_name() {
        assert!(which_on_path("definitely-not-a-real-binary-xyzzy").is_none());
    }

    #[cfg(not(windows))]
    #[test]
    fn zsh_integration_appends_b_marker_to_ps1_in_precmd() {
        let _ = inject_shell_integration(PathBuf::from("/bin/zsh"));
        let content = std::fs::read_to_string(
            std::env::temp_dir().join("aiterm_zsh").join(".zshrc"),
        )
        .expect("zshrc should have been written");

        assert!(
            content.contains(r#"printf '\x1b]133;A\x07'"#),
            "expected the existing A marker printf to still be present"
        );
        assert!(
            content.contains(r#"local b_marker=$'%{\e]133;B\a%}'"#),
            "expected the precmd hook to compute a B marker to append to PS1"
        );
        assert!(
            content.contains(r#"if [[ "$PS1" != *"$b_marker"* ]]; then"#),
            "expected a guard against appending the B marker more than once"
        );
        assert!(
            content.contains(r#"PS1="${PS1}${b_marker}""#),
            "expected PS1 to be extended with the B marker"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn bash_integration_appends_b_marker_to_ps1_after_prompt_command_chain() {
        let spec = inject_shell_integration(PathBuf::from("/bin/bash"));
        let rcfile_idx = spec
            .args
            .iter()
            .position(|a| a == "--rcfile")
            .expect("bash spec should pass --rcfile");
        let rcfile = PathBuf::from(&spec.args[rcfile_idx + 1]);
        let content = std::fs::read_to_string(rcfile).expect("bashrc should have been written");

        assert!(
            content.contains(r#"printf '\x1b]133;A\x07'"#),
            "expected the existing A marker printf to still be present"
        );
        assert!(
            content.contains("__aiterm_append_b_marker() {"),
            "expected a dedicated function for appending the B marker, kept separate from __aiterm_precmd"
        );
        assert!(
            content.contains(r#"local b_marker=$'\[\e]133;B\a\]'"#),
            "expected the B marker append function to compute a B marker"
        );
        assert!(
            content.contains(r#"if [[ "$PS1" != *"$b_marker"* ]]; then"#),
            "expected a guard against appending the B marker more than once"
        );
        assert!(
            content.contains(r#"PS1="${PS1}${b_marker}""#),
            "expected PS1 to be extended with the B marker"
        );
        assert!(
            content.contains(
                r#"PROMPT_COMMAND="__aiterm_precmd${PROMPT_COMMAND:+;$PROMPT_COMMAND};__aiterm_append_b_marker""#
            ),
            "expected __aiterm_append_b_marker to run LAST in PROMPT_COMMAND — after any \
             framework's own PROMPT_COMMAND entries (which __aiterm_precmd is prepended \
             before, to capture $? correctly) have already finalized PS1 for this cycle, \
             so the B marker survives even if a framework fully reassigns PS1 rather than \
             appending to it"
        );
        assert!(
            content.contains(r#"if [[ $__aiterm_in_precmd -eq 1 ]]; then"#),
            "expected __aiterm_preexec to skip entirely while __aiterm_in_precmd is set — \
             the DEBUG trap fires again for EACH semicolon-separated PROMPT_COMMAND entry \
             (including calling __aiterm_append_b_marker itself), and without this guard a \
             spurious C marker fires before B, before the user has typed anything, wrongly \
             tracking a garbage block that then blocks the real command's recovery"
        );
        assert!(
            content.contains("__aiterm_in_precmd=1"),
            "expected __aiterm_precmd to set the guard flag (after capturing $?, not before)"
        );
        assert!(
            content.contains("__aiterm_in_precmd=0"),
            "expected __aiterm_append_b_marker to clear the guard flag at the end of the \
             PROMPT_COMMAND chain"
        );

        // `local ec=$?` MUST stay the first statement in __aiterm_precmd — a bare bash
        // assignment resets $? to 0 (confirmed empirically: `bash -c 'false; echo "$?";
        // x=1; echo "$?"'` prints "1" then "0"), so if __aiterm_in_precmd=1 were ever
        // reordered ahead of it, every command's exit code would be silently misreported
        // as 0. This isn't a hypothetical — an earlier draft of this fix's design doc got
        // this backwards (claimed a bare assignment was safe), caught only by a code
        // review that actually tested the claim. Pin the ordering here so a future edit
        // that swaps these two lines fails a test instead of shipping silently.
        let ec_pos = content.find("local ec=$?").expect("local ec=$? should be present");
        // 檔案前面還有一個初始值 `__aiterm_in_precmd=1`（擋住 rc 檔後半段的假 C），
        // 這裡只比 __aiterm_precmd 函式裡面的那一個。
        let precmd_pos = content.find("__aiterm_precmd() {").expect("__aiterm_precmd should be present");
        let flag_set_pos = precmd_pos
            + content[precmd_pos..]
                .find("__aiterm_in_precmd=1")
                .expect("__aiterm_in_precmd=1 should be present in __aiterm_precmd");
        assert!(
            ec_pos < flag_set_pos,
            "local ec=$? must come before __aiterm_in_precmd=1 is set, or the exit code \
             capture breaks for every command"
        );
    }

    /// 假的 claude：把收到的每個參數一行寫進 $FAKE_CLAUDE_OUT。
    #[cfg(not(windows))]
    fn fake_claude_bin() -> (std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("aiterm-fake-claude-{}", uuid::Uuid::new_v4()));
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = bin.join("claude");
        std::fs::write(&script, "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > \"$FAKE_CLAUDE_OUT\"\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (root, bin)
    }

    /// 用 AITerm 實際產生的整合設定啟動一個互動式 shell 跑 `line`，回傳假 claude 收到的參數。
    #[cfg(not(windows))]
    fn run_claude_line(shell: &str, line: &str, settings_env: Option<&str>) -> Option<Vec<String>> {
        let envs: Vec<(&str, &str)> = settings_env.map(|s| ("AITERM_CLAUDE_SETTINGS", s)).into_iter().collect();
        run_claude_line_env(shell, line, &envs)
    }

    /// 同 `run_claude_line`，環境變數由呼叫端指定（例如 `AITERM_CLAUDE_MCP`）。
    #[cfg(not(windows))]
    fn run_claude_line_env(shell: &str, line: &str, extra_env: &[(&str, &str)]) -> Option<Vec<String>> {
        use std::process::Command;
        if !std::path::Path::new(shell).exists() {
            return None;
        }
        let (root, bin) = fake_claude_bin();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let out = root.join("args.txt");
        let spec = inject_shell_integration(PathBuf::from(shell));
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args).args(["-i", "-c", line]);
        cmd.env_clear()
            .env("HOME", &home)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("FAKE_CLAUDE_OUT", &out);
        for (k, v) in &spec.envs {
            cmd.env(k, v);
        }
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let status = cmd.status().unwrap();
        assert!(status.success(), "{shell} exited with {status}");
        let text = std::fs::read_to_string(&out).ok()?;
        Some(text.lines().map(str::to_owned).collect())
    }

    /// 跟 `run_claude_line` 一樣，但回傳 shell 的 stdout 位元組與離開碼（假 claude 以 `FAKE_EXIT` 指定離開碼，並印一行 RAN）。
    #[cfg(not(windows))]
    fn run_claude_capture(shell: &str, line: &str, fake_exit: i32) -> Option<(Vec<u8>, i32)> {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;
        if !std::path::Path::new(shell).exists() {
            return None;
        }
        let (root, bin) = fake_claude_bin();
        std::fs::write(bin.join("claude"), "#!/bin/sh\necho RAN\nexit ${FAKE_EXIT:-0}\n").unwrap();
        std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let spec = inject_shell_integration(PathBuf::from(shell));
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args).args(["-i", "-c", line]);
        cmd.env_clear().env("HOME", &home).env("PATH", format!("{}:/usr/bin:/bin", bin.display())).env("FAKE_EXIT", fake_exit.to_string());
        for (k, v) in &spec.envs {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        Some((out.stdout, out.status.code().unwrap_or(-1)))
    }

    /// 問題收集靠這兩個標記確定分頁裡真的有 Claude Code 在跑；少了開頭，提問會被 shell 當指令執行。
    #[cfg(not(windows))]
    #[test]
    fn claude_function_brackets_the_run_with_start_and_end_markers_and_keeps_the_exit_code() {
        const START: &[u8] = b"\x1b]7771;claude=1\x07";
        const END: &[u8] = b"\x1b]7771;claude=0\x07";
        let pos = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).position(|w| w == needle);
        for shell in ["/bin/bash", "/bin/zsh"] {
            let Some((out, code)) = run_claude_capture(shell, "claude", 3) else { continue };
            let (s, ran, e) = (pos(&out, START), pos(&out, b"RAN"), pos(&out, END));
            assert!(s.is_some() && ran.is_some() && e.is_some(), "{shell}: {:?}", String::from_utf8_lossy(&out));
            assert!(s < ran && ran < e, "{shell}: 順序要是 開始標記 → claude 輸出 → 結束標記");
            assert_eq!(code, 3, "{shell}: 包一層之後 claude 的離開碼不能丟");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn claude_function_adds_settings_in_bash_and_zsh() {
        for shell in ["/bin/bash", "/bin/zsh"] {
            let Some(args) = run_claude_line(shell, "claude --model haiku 'a b'", Some("/tmp/s p/x.json")) else {
                eprintln!("skip {shell}: not installed");
                continue;
            };
            assert_eq!(args, ["--settings", "/tmp/s p/x.json", "--model", "haiku", "a b"], "{shell}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn claude_function_leaves_explicit_settings_alone() {
        for shell in ["/bin/bash", "/bin/zsh"] {
            for line in ["claude --settings /d/s.json -p hi", "claude --settings=/d/s.json -p hi"] {
                let Some(args) = run_claude_line(shell, line, Some("/tmp/x.json")) else { continue };
                assert!(!args.contains(&"/tmp/x.json".to_owned()), "{shell} {line}: {args:?}");
                assert_eq!(args.last().map(String::as_str), Some("hi"), "{shell} {line}");
            }
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn claude_function_passes_through_when_no_settings_env() {
        for shell in ["/bin/bash", "/bin/zsh"] {
            let Some(args) = run_claude_line(shell, "claude -p hi", None) else { continue };
            assert_eq!(args, ["-p", "hi"], "{shell}");
        }
    }

    #[test]
    fn powershell_script_defines_the_claude_function_without_clobbering_user_ones() {
        let s = POWERSHELL_INTEGRATION_SCRIPT;
        assert!(s.contains("function global:claude"));
        assert!(s.contains("$env:AITERM_CLAUDE_SETTINGS"));
        assert!(
            s.contains("-not (Get-Command claude -CommandType Function,Alias"),
            "使用者自己的 claude 別名／函式優先"
        );
        assert!(s.contains("--settings"));
    }

    /// 建一個 MCP 設定檔（內容不重要，函式只看檔案在不在）。
    #[cfg(not(windows))]
    fn mcp_file() -> String {
        let d = std::env::temp_dir().join(format!("aiterm-mcp-env-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("s p.mcp.json");
        std::fs::write(&p, "{}").unwrap();
        p.to_string_lossy().into_owned()
    }

    #[cfg(not(windows))]
    #[test]
    fn claude_function_adds_mcp_config_only_when_the_file_exists() {
        for shell in ["/bin/bash", "/bin/zsh"] {
            let f = mcp_file();
            let Some(args) = run_claude_line_env(shell, "claude -p hi", &[("AITERM_CLAUDE_SETTINGS", "/tmp/x.json"), ("AITERM_CLAUDE_MCP", &f)]) else { continue };
            assert_eq!(args, ["--settings", "/tmp/x.json", "--mcp-config", f.as_str(), "-p", "hi"], "{shell}");
            let missing = format!("{f}.missing");
            let args = run_claude_line_env(shell, "claude -p hi", &[("AITERM_CLAUDE_SETTINGS", "/tmp/x.json"), ("AITERM_CLAUDE_MCP", &missing)]).unwrap();
            assert_eq!(args, ["--settings", "/tmp/x.json", "-p", "hi"], "{shell}：檔案不存在（沒登記給問題處理）就不能帶入");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn claude_function_adds_mcp_config_even_without_a_settings_env() {
        for shell in ["/bin/bash", "/bin/zsh"] {
            let f = mcp_file();
            let Some(args) = run_claude_line_env(shell, "claude hi", &[("AITERM_CLAUDE_MCP", &f)]) else { continue };
            assert_eq!(args, ["--mcp-config", f.as_str(), "hi"], "{shell}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn claude_function_does_not_duplicate_an_explicit_mcp_config() {
        for shell in ["/bin/bash", "/bin/zsh"] {
            let f = mcp_file();
            for line in ["claude --mcp-config /d/m.json hi", "claude --mcp-config=/d/m.json hi"] {
                let Some(args) = run_claude_line_env(shell, line, &[("AITERM_CLAUDE_MCP", &f)]) else { continue };
                assert!(!args.contains(&f), "{shell} {line}: {args:?}");
                assert_eq!(args.last().map(String::as_str), Some("hi"), "{shell} {line}");
            }
        }
    }

    #[test]
    fn powershell_script_adds_mcp_config_only_when_the_file_exists() {
        let s = POWERSHELL_INTEGRATION_SCRIPT;
        assert!(s.contains("$env:AITERM_CLAUDE_MCP"));
        assert!(s.contains("Test-Path -LiteralPath $env:AITERM_CLAUDE_MCP"));
        assert!(s.contains("--mcp-config"));
    }

    #[cfg(not(windows))]
    #[test]
    fn claude_function_does_not_override_a_user_alias() {
        for (shell, rc) in [("/bin/bash", ".bashrc"), ("/bin/zsh", ".zshrc")] {
            if !std::path::Path::new(shell).exists() {
                continue;
            }
            let (root, bin) = fake_claude_bin();
            let home = root.join("home");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join(rc), "alias claude='claude --user-alias'\nshopt -s expand_aliases 2>/dev/null\n").unwrap();
            let out = root.join("args.txt");
            let spec = inject_shell_integration(PathBuf::from(shell));
            let mut cmd = std::process::Command::new(&spec.program);
            cmd.args(&spec.args).args(["-i", "-c", "claude hi"]);
            cmd.env_clear()
                .env("HOME", &home)
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env("FAKE_CLAUDE_OUT", &out)
                .env("AITERM_CLAUDE_SETTINGS", "/tmp/x.json");
            for (k, v) in &spec.envs {
                cmd.env(k, v);
            }
            let output = cmd.output().unwrap();
            assert!(output.status.success());
            let stderr = String::from_utf8_lossy(&output.stderr);
            // 別名在 parse 階段就會展開：`claude() {` 會被展開成別名內容而語法錯誤，
            // 即使外面的 if 守衛不會執行它。所以函式必須用 `function claude {` 的寫法定義。
            assert!(!stderr.contains("syntax error"), "{shell}：不能在每個分頁啟動時噴語法錯誤：{stderr}");
            let args: Vec<String> = std::fs::read_to_string(&out).unwrap().lines().map(str::to_owned).collect();
            assert_eq!(args, ["--user-alias", "hi"], "{shell}：別名要原樣生效，不被 AITerm 的函式蓋掉");
        }
    }
}
