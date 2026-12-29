//! `porchr update`: porchr를 깐 방법을 알아내 그 방법으로 새 릴리스로 올린다.
//!
//! - 설치 스크립트로 깐 것(깐 것 목록 `<데이터 폴더>/install.toml`에 지금 도는 이 실행 파일이 있다): 그 릴리스의 install.sh를 받아 돌린다
//! - Homebrew로 깐 것(실행 파일이 `<prefix>/Cellar/<formula>/<판>/bin/`에 있다): `brew update` 뒤 `brew upgrade <formula>`
//! - 소스에서 빌드했거나 링크로 둔 것: 건드리지 않고 올리는 방법을 보인다
//!
//! 바깥으로 요청을 보내는 것은 사용자가 이 명령을 친 때뿐이다 (저절로 확인하지 않는다). 받기는 설치 스크립트처럼 curl로 하고, 릴리스 주소도
//! 같은 환경 변수(`PORCHR_RELEASE_URL`)를 따른다. 도는 코어는 올리는 동안 건드리지 않는다: 올린 뒤 하던 일이 없고 터미널이면 끌지 묻는다

use crate::cmd_stop;
use anyhow::{bail, Context, Result};
use porchr_client::client::Client;
use porchr_client::paths::Paths;
use porchr_proto::rpc::{method, OnUiQuitResult};
use porchr_proto::SessionInfo;
use serde_json::json;
use std::cmp::Ordering;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// 최신 릴리스의 자산이 있는 주소 (install.sh의 LATEST와 같다)
const LATEST: &str = "https://github.com/porchr/porchr/releases/latest/download";

/// 이 porchr를 깐 방법
#[derive(Debug, Clone, PartialEq, Eq)]
enum Method {
    /// 설치 스크립트가 릴리스 바이너리로 깔았다 (`bin_dir`: 깐 자리, `recorded`: 깐 것 목록의 porchr 판)
    Script { bin_dir: PathBuf, recorded: Option<String> },
    /// Homebrew formula
    Brew { prefix: PathBuf, formula: String },
    /// 설치 스크립트가 소스에서 빌드해 깔았다 (`dir`: 네 저장소가 나란히 있는 폴더. 받아서 빌드했으면 그 임시 폴더라 이제 없다)
    Source { dir: PathBuf, bin_dir: PathBuf },
    /// 둘 다 아니다: 직접 빌드한 것, 빌드한 것을 가리키는 링크 (`exe`: 링크를 푼 실행 파일)
    Other { exe: PathBuf },
}

/// 깐 것 목록 (install.sh가 쓴다)에서 읽는 것
struct Receipt {
    from: String,
    porchr: Option<String>,
    files: Vec<PathBuf>,
}

impl Receipt {
    fn read(path: &Path) -> Option<Self> {
        let t: toml::Table = fs::read_to_string(path).ok()?.parse().ok()?;
        let from = t.get("from")?.as_str()?.to_string();
        let files = t.get("files")?.as_array()?.iter().filter_map(|f| f.as_str().map(PathBuf::from)).collect();
        Some(Self { from, porchr: t.get("porchr").and_then(|v| v.as_str()).map(String::from), files })
    }
}

/// 실행 파일(`exe`)과 데이터 폴더로 깐 방법을 가린다
fn detect(exe: &Path, data: &Path) -> Method {
    let real = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    if let Some(m) = brew_cellar(&real) {
        return m;
    }
    if let Some(r) = Receipt::read(&data.join("install.toml")) {
        // 목록에 있어도 그 자리가 이제 링크면(개발 빌드를 이어 두었다) 설치 스크립트가 건너뛰는 것이다: 깐 것이 아니다
        let ours = r.files.iter().find(|f| fs::symlink_metadata(f).is_ok_and(|m| m.is_file()) && fs::canonicalize(f).is_ok_and(|p| p == real));
        if let Some(bin_dir) = ours.and_then(|f| f.parent()).map(PathBuf::from) {
            return match r.from.strip_prefix("source:") {
                Some(dir) => Method::Source { dir: PathBuf::from(dir), bin_dir },
                None => Method::Script { bin_dir, recorded: r.porchr },
            };
        }
    }
    Method::Other { exe: real }
}

/// `<prefix>/Cellar/<formula>/<판>/bin/porchr`
fn brew_cellar(real: &Path) -> Option<Method> {
    let bin = real.parent().filter(|p| p.ends_with("bin"))?;
    let formula = bin.parent()?.parent()?;
    let cellar = formula.parent().filter(|p| p.ends_with("Cellar"))?;
    Some(Method::Brew { prefix: cellar.parent()?.to_path_buf(), formula: formula.file_name()?.to_str()?.to_string() })
}

impl Method {
    /// 어떻게 깔았나 한 마디
    fn label(&self) -> String {
        match self {
            Self::Script { .. } => t!("cli.update.by_script"),
            Self::Brew { .. } => t!("cli.update.by_brew"),
            Self::Source { .. } => t!("cli.update.by_source"),
            Self::Other { .. } => t!("cli.update.by_other"),
        }
        .into_owned()
    }

    /// `porchr update`가 올리지 않는 것이면 올리는 방법
    fn by_hand(&self) -> Option<String> {
        match self {
            Self::Script { .. } | Self::Brew { .. } => None,
            Self::Source { dir, bin_dir } => {
                let env = if Some(bin_dir) == default_bin_dir().as_ref() { String::new() } else { format!("PORCHR_BIN_DIR={} ", shell_word(bin_dir)) };
                let script = dir.join("porchr/install/install.sh");
                Some(if script.is_file() {
                    let command = format!("{env}sh {} --from-source --source-dir {}", shell_word(&script), shell_word(dir));
                    t!("cli.update.how_source_dir", dir = dir.display(), command = command).into_owned()
                } else {
                    t!("cli.update.how_source", command = format!("curl -fsSL {LATEST}/install.sh | {env}sh -s -- --from-source")).into_owned()
                })
            }
            Self::Other { exe } => Some(t!("cli.update.how_other", path = exe.display()).into_owned()),
        }
    }
}

/// 설치 스크립트가 따로 듣지 않으면 까는 자리
fn default_bin_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin"))
}

/// 셸에 그대로 붙여 넣어도 되는 한 낱말 (흔한 글자뿐이면 그대로, 아니면 따옴표로)
fn shell_word(p: &Path) -> String {
    let s = p.display().to_string();
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_./@%+,:=-".contains(c)) {
        s
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// 두 판의 앞뒤 (SemVer 차례: `1.2.3-rc.1` < `1.2.3`). 판 번호 모양이 아니면 None
fn compare(a: &str, b: &str) -> Option<Ordering> {
    let (a, b) = (Version::parse(a)?, Version::parse(b)?);
    Some(a.core.cmp(&b.core).then_with(|| match (a.pre.is_empty(), b.pre.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => a.pre.cmp(&b.pre),
    }))
}

struct Version {
    core: [u64; 3],
    pre: Vec<Pre>,
}

/// 앞 판(`-` 뒤)의 한 칸: 숫자가 글자보다 앞이다 (늘어놓은 차례가 그 차례)
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Pre {
    Number(u64),
    Text(String),
}

impl Version {
    fn parse(v: &str) -> Option<Self> {
        let v = v.split('+').next()?;
        let (core, pre) = v.split_once('-').map_or((v, None), |(c, p)| (c, Some(p)));
        let core: Vec<u64> = core.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
        let pre = pre.map_or_else(Vec::new, |p| p.split('.').map(|s| s.parse().map_or_else(|_| Pre::Text(s.into()), Pre::Number)).collect());
        Some(Self { core: core.try_into().ok()?, pre })
    }
}

/// 릴리스 하나: 판과 그 자산이 있는 주소
struct Release {
    version: String,
    base: String,
}

/// 최신 릴리스 (`release.toml`의 porchr). 받을 주소는 설치 스크립트와 같다: `PORCHR_RELEASE_URL`이 있으면 그것, 없으면 GitHub의 최신.
/// 최신으로 판을 알았으면 나머지는 그 판 주소로 받는다 (받는 사이에 새 릴리스가 나와도 섞이지 않게)
async fn latest() -> Result<Release> {
    let set = std::env::var("PORCHR_RELEASE_URL").ok().filter(|u| !u.is_empty()).map(|u| u.strip_suffix('/').unwrap_or(&u).to_string());
    let from = set.as_deref().unwrap_or(LATEST);
    let list = fetch(&format!("{from}/release.toml")).await?;
    let version = list
        .parse::<toml::Table>()
        .ok()
        .and_then(|t| t.get("porchr")?.as_str().map(String::from))
        .with_context(|| t!("cli.update.bad_release", url = from))?;
    let base = set.unwrap_or_else(|| format!("https://github.com/porchr/porchr/releases/download/v{version}"));
    Ok(Release { version, base })
}

/// 다시 받아 볼 실패인가: 이름을 찾지 못함(5·6), 시간 초과(28), 서버가 잠깐 안 됨. curl의 `--retry`·install.sh의 `fetch`와 같다
fn worth_retrying(exit: Option<i32>, http: &str) -> bool {
    match exit {
        Some(5 | 6 | 28) => true,
        Some(22) => matches!(http, "408" | "429" | "500" | "502" | "503" | "504"),
        _ => false,
    }
}

/// curl의 `--retry`는 쓰지 않는다: macOS 27.3의 curl(8.14.1)은 그것을 주면 받지 못했거나 도중에 끊겼어도 0으로 끝난다 (`~/.curlrc`의 것도 0으로
/// 끈다)
async fn fetch(url: &str) -> Result<String> {
    let mut tries = 0;
    loop {
        let out = tokio::process::Command::new("curl")
            .args(["-fsSL", "--retry", "0", "--connect-timeout", "15", "--max-time", "120", "--proto", "=https,file", "-w", r"\n%{http_code}", url])
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()
            .await
            .with_context(|| t!("cli.update.no_curl"))?;
        // 마지막 줄은 HTTP 상태 코드다. 끊긴 본문은 글자 가운데서 잘렸을 수 있다: 글인지는 다 받은 것만 본다
        let at = out.stdout.iter().rposition(|b| *b == b'\n').unwrap_or(out.stdout.len());
        let (body, http) = out.stdout.split_at(at);
        if out.status.success() {
            return String::from_utf8(body.to_vec()).ok().with_context(|| t!("cli.update.fetch_failed", url = url));
        }
        if tries == 3 || !worth_retrying(out.status.code(), String::from_utf8_lossy(http).trim()) {
            bail!("{}", t!("cli.update.fetch_failed", url = url));
        }
        tokio::time::sleep(Duration::from_secs(1 << tries)).await;
        tries += 1;
    }
}

/// `porchr update`. `check`면 깐 판과 최신 판만 보인다
pub async fn run(paths: &Paths, check: bool) -> Result<()> {
    let exe = std::env::current_exe().context("current_exe")?;
    let how = detect(&exe, &paths.data);
    let have = env!("CARGO_PKG_VERSION");
    println!("{}", t!("cli.update.installed", version = have, how = how.label()));
    // 올리지 않을 것이면 바깥에 묻지 않는다
    if let Some(by_hand) = how.by_hand().filter(|_| !check) {
        bail!("{by_hand}");
    }
    let new = latest().await?;
    println!("{}", t!("cli.update.latest", version = new.version));
    match compare(&new.version, have) {
        None => bail!("{}", t!("cli.update.bad_version", version = new.version)),
        // 설치 스크립트는 porchr부터 바꾸고 깐 것 목록을 맨 끝에 쓴다: 목록의 판이 다르면 지난번이 도중에 멈춘 것이다 (porchr-ui나 플러그인이
        // 옛 판으로 남았다). 이미 최신이라고 하지 않고 다시 깐다
        Some(Ordering::Equal) if matches!(&how, Method::Script { recorded: Some(r), .. } if compare(r, have) != Some(Ordering::Equal)) => {
            println!("{}", t!("cli.update.unfinished"));
            if check {
                println!("{}", t!("cli.update.available"));
                return Ok(());
            }
        }
        Some(Ordering::Equal) => {
            println!("{}", t!("cli.update.up_to_date"));
            return Ok(());
        }
        Some(Ordering::Less) => {
            println!("{}", t!("cli.update.ahead"));
            return Ok(());
        }
        Some(Ordering::Greater) if check => {
            println!("{}", how.by_hand().unwrap_or_else(|| t!("cli.update.available").into_owned()));
            return Ok(());
        }
        Some(Ordering::Greater) => {}
    }
    let (version, told) = match &how {
        Method::Script { bin_dir, .. } => {
            run_installer(&new, bin_dir, &paths.data).await?;
            // 도는 코어를 그대로 두었다는 말은 설치 스크립트가 이미 했다
            (new.version, true)
        }
        Method::Brew { prefix, formula } => (run_brew(prefix, formula, &new.version).await?, false),
        Method::Source { .. } | Method::Other { .. } => unreachable!("위에서 올리는 방법을 보이고 끝냈다"),
    };
    // 새 판은 이미 깔렸다: 코어에 묻거나 끄다가 난 오류로 올리기가 실패했다고 하지 않는다
    if let Err(e) = after(paths, &version, told).await {
        eprintln!("porchr: {}", t!("cli.update.core_unknown", error = format!("{e:#}")));
    }
    Ok(())
}

/// 그 릴리스의 설치 스크립트를 돌린다: 깐 자리 그대로 (`curl … | sh`처럼 표준 입력으로 준다. 스크립트는 표준 입력을 읽지 않는다)
async fn run_installer(new: &Release, bin_dir: &Path, data: &Path) -> Result<()> {
    let script = fetch(&format!("{}/install.sh", new.base)).await?;
    let mut child = tokio::process::Command::new("sh")
        .args(["-s", "--", "--version", &new.version])
        .env("PORCHR_BIN_DIR", bin_dir)
        .env("PORCHR_DATA_DIR", data)
        .stdin(Stdio::piped())
        .spawn()
        .context("sh")?;
    let mut stdin = child.stdin.take().context("sh stdin")?;
    // 스크립트가 먼저 끝나면 쓰기가 끊긴다: 결과는 종료 코드로 본다
    let _ = tokio::io::AsyncWriteExt::write_all(&mut stdin, script.as_bytes()).await;
    drop(stdin);
    if !child.wait().await.context("sh")?.success() {
        bail!("{}", t!("cli.update.installer_failed"));
    }
    Ok(())
}

/// 새로 깐 바이너리의 판을 묻는 시간: macOS는 처음 실행하는 파일을 먼저 검사해서 몇 초 걸리기도 한다
const FIRST_RUN_WAIT: Duration = Duration::from_secs(30);

/// `brew update`(brew는 하루에 한 번만 저절로 해서, 막 나온 판의 formula를 모를 수 있다) 뒤 `brew upgrade <formula>`. 돌려주는 값은 깔린 판.
/// `brew update`가 실패해도(porchr와 상관없는 tap 하나를 받지 못했다 …) 올려 본다: 새 formula를 받지 못했으면 아래에서 옛 판이라고 알린다
async fn run_brew(prefix: &Path, formula: &str, want: &str) -> Result<String> {
    let own = prefix.join("bin/brew");
    let brew = if own.is_file() { own } else { PathBuf::from("brew") };
    for args in [vec!["update"], vec!["upgrade", formula]] {
        let shown = format!("brew {}", args.join(" "));
        println!("{}", t!("cli.update.running", command = shown));
        let done = tokio::process::Command::new(&brew).args(&args).status().await.with_context(|| t!("cli.update.no_brew", brew = brew.display()))?;
        if !done.success() {
            let failed = t!("cli.update.brew_failed", command = shown);
            if args[0] == "upgrade" {
                bail!("{failed}");
            }
            eprintln!("porchr: {failed}");
        }
    }
    let version = porchr_client::version_within(&prefix.join("bin/porchr"), FIRST_RUN_WAIT).await.with_context(|| t!("cli.update.no_version", path = prefix.join("bin/porchr").display()))?;
    if compare(&version, want).is_none_or(|o| o == Ordering::Less) {
        bail!("{}", t!("cli.update.brew_behind", version = version, latest = want));
    }
    println!("{}", t!("cli.update.done", version = version));
    Ok(version)
}

/// 도는 코어가 하는 일
struct Busy {
    turns: usize,
    background: usize,
    sessions: usize,
    uis: usize,
    busy: bool,
}

impl Busy {
    async fn of(c: &mut Client) -> Result<Self> {
        let list: Vec<SessionInfo> = c.call_as(method::SESSION_LIST, json!({})).await?;
        let turns = list.iter().filter(|i| i.state.in_turn()).count();
        let mut b = Self { turns, background: 0, sessions: list.len(), uis: 0, busy: turns > 0 };
        // 옛 코어는 모른다: 도는 턴만 본다
        if let Ok(q) = c.call_as::<_, OnUiQuitResult>(method::CORE_ON_UI_QUIT, json!({})).await {
            b.background = q.background as usize;
            b.uis = q.ui_clients as usize;
            b.busy = b.busy || q.busy || q.turns > 0 || q.background > 0;
        }
        Ok(b)
    }
}

/// 올린 뒤: 옛 코어가 돌고 있으면 그대로 두었다고 알린다. 하던 일이 없고 터미널이면 끌지 묻는다. `told`: 설치 스크립트가 도는 코어 이야기를 이미 했다
async fn after(paths: &Paths, new: &str, told: bool) -> Result<()> {
    let Ok(mut c) = Client::connect(paths, false).await else { return Ok(()) };
    let running = c.hello(porchr_proto::rpc::CLI_CLIENT).await?.core_version;
    if running == new {
        return Ok(());
    }
    let b = Busy::of(&mut c).await?;
    let left = |b: &Busy| t!("cli.update.core_left", version = running, turns = b.turns, background = b.background).into_owned();
    if b.busy || !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        // 설치 스크립트는 백그라운드 작업은 말하지 않는다
        if !told || b.background > 0 {
            println!("{}", left(&b));
        }
        return Ok(());
    }
    println!("{}", t!("cli.update.core_idle", version = running, sessions = b.sessions));
    if b.uis > 0 {
        println!("{}", t!("cli.update.core_uis", n = b.uis));
    }
    print!("{} ", t!("cli.update.ask_stop"));
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !is_yes(&answer) {
        println!("{}", t!("cli.update.core_kept"));
        return Ok(());
    }
    // 묻는 동안 턴이 시작됐으면 끄지 않는다
    let b = Busy::of(&mut c).await?;
    if b.busy {
        println!("{}", left(&b));
        return Ok(());
    }
    cmd_stop(paths).await
}

/// 예 (한글 상태로 친 ㅛ도). 나머지는 모두 아니오
fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes" | "ㅛ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_passing_troubles_are_fetched_again() {
        for (exit, http) in [(6, "000"), (28, "000"), (22, "503"), (22, "429")] {
            assert!(worth_retrying(Some(exit), http), "{exit} {http}");
        }
        for (exit, http) in [(Some(22), "404"), (Some(22), ""), (Some(18), "200"), (Some(7), "000"), (Some(37), "000"), (None, "503")] {
            assert!(!worth_retrying(exit, http), "{exit:?} {http}");
        }
    }

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("porchr-update-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Self(fs::canonicalize(d).unwrap())
        }

        fn file(&self, rel: &str) -> PathBuf {
            let p = self.0.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "").unwrap();
            p
        }

        fn receipt(&self, from: &str, files: &[&Path]) -> PathBuf {
            let files: Vec<String> = files.iter().map(|f| format!("  \"{}\",", f.display())).collect();
            fs::create_dir_all(self.0.join("data")).unwrap();
            fs::write(self.0.join("data/install.toml"), format!("# 깐 것\nporchr = \"0.1.1\"\nfrom = \"{from}\"\nfiles = [\n{}\n]\n", files.join("\n"))).unwrap();
            self.0.join("data")
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn finds_how_it_was_installed() {
        let d = Dir::new("detect");
        let bin = d.file("home/.local/bin/porchr");
        let bin_dir = bin.parent().unwrap().to_path_buf();
        assert_eq!(detect(&bin, &d.0.join("없음")), Method::Other { exe: bin.clone() }, "깐 것 목록이 없으면 모른다");
        let data = d.receipt("https://github.com/porchr/porchr/releases/download/v0.1.1", &[&bin]);
        let script = Method::Script { bin_dir: bin_dir.clone(), recorded: Some("0.1.1".into()) };
        assert_eq!(detect(&bin, &data), script);
        let link = d.0.join("porchr-link");
        std::os::unix::fs::symlink(&bin, &link).unwrap();
        assert_eq!(detect(&link, &data), script, "깐 것을 가리키는 링크로 불러도");
        let built = d.file("repo/target/release/porchr");
        assert_eq!(detect(&built, &data), Method::Other { exe: built.clone() }, "목록에 없는 실행 파일");
        let data = d.receipt("source:/src/bundle", &[&bin]);
        assert_eq!(detect(&bin, &data), Method::Source { dir: "/src/bundle".into(), bin_dir });
        // 깔린 자리를 개발 빌드의 링크로 바꿔 두었다: 설치 스크립트가 건너뛰는 것이라 깐 것으로 보지 않는다
        fs::remove_file(&bin).unwrap();
        std::os::unix::fs::symlink(&built, &bin).unwrap();
        assert_eq!(detect(&bin, &data), Method::Other { exe: built });
    }

    #[test]
    fn finds_homebrew_by_its_cellar() {
        let d = Dir::new("brew");
        let real = d.file("brew/Cellar/porchr/0.1.1/bin/porchr");
        fs::create_dir_all(d.0.join("brew/bin")).unwrap();
        let link = d.0.join("brew/bin/porchr");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let want = Method::Brew { prefix: d.0.join("brew"), formula: "porchr".into() };
        assert_eq!(detect(&link, &d.0.join("data")), want);
        // 설치 스크립트로도 깔아 둔 적이 있어도, 지금 도는 것이 Homebrew의 것이면 Homebrew로
        let data = d.receipt("https://x", &[&d.file("home/.local/bin/porchr")]);
        assert_eq!(detect(&link, &data), want);
    }

    #[test]
    fn versions_in_order() {
        use Ordering::*;
        for (a, b, want) in [
            ("0.2.0", "0.1.1", Greater),
            ("0.1.1", "0.1.1", Equal),
            ("0.1.10", "0.1.9", Greater),
            ("0.2.0-rc.1", "0.2.0", Less),
            ("0.2.0-rc.2", "0.2.0-rc.10", Less),
            ("0.2.0-rc.1", "0.2.0-1", Greater),
            ("0.2.0-rc", "0.2.0-rc.1", Less),
            ("0.2.0-rc.1", "0.1.9", Greater),
            ("0.2.0+build", "0.2.0", Equal),
        ] {
            assert_eq!(compare(a, b), Some(want), "{a} {b}");
        }
        for bad in ["", "0.1", "v0.1.0", "0.1.0.0", "최신"] {
            assert_eq!(compare(bad, "0.1.0"), None, "{bad}");
        }
    }

    #[test]
    fn shows_how_to_upgrade_a_source_install() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let d = Dir::new("by-hand");
        d.file("my src/porchr/install/install.sh");
        let dir = d.0.join("my src");
        let m = Method::Source { dir: dir.clone(), bin_dir: "/opt/tools".into() }.by_hand().unwrap();
        assert!(m.contains(&format!("PORCHR_BIN_DIR=/opt/tools sh '{0}/porchr/install/install.sh' --from-source --source-dir '{0}'", dir.display())), "{m}");
        let m = Method::Source { dir: d.0.join("없음"), bin_dir: default_bin_dir().unwrap() }.by_hand().unwrap();
        assert!(m.contains("/install.sh | sh -s -- --from-source"), "받아서 빌드한 폴더는 이제 없다: {m}");
        assert!(Method::Other { exe: "/repo/target/release/porchr".into() }.by_hand().unwrap().contains("/repo/target/release/porchr"));
        assert_eq!(Method::Script { bin_dir: "/b".into(), recorded: None }.by_hand(), None);
        assert_eq!(shell_word(Path::new("/a/it's")), "'/a/it'\\''s'");
    }

    #[test]
    fn only_a_clear_yes_stops_the_core() {
        for y in ["y\n", "Y", " yes \n", "ㅛ\n"] {
            assert!(is_yes(y), "{y:?}");
        }
        for n in ["", "\n", "n\n", "yy\n", "stop\n"] {
            assert!(!is_yes(n), "{n:?}");
        }
    }
}
