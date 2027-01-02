//! porchr 바이너리: 코어 데몬(`porchr daemon`)과 CLI.

// 글 두 언어: locales/cli.yml, 고르는 것은 porchr_client::lang (설정 파일 맨 위 lang > 영어)
rust_i18n::i18n!("locales", fallback = "en");

#[macro_use]
extern crate rust_i18n;

mod text;
mod update;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use porchr_client::client::Client;
use porchr_client::paths::Paths;
use porchr_client::{Compat, VersionGap};
use porchr_core::adapter::AgentAdapter;
use porchr_core::index::{Index, NoIndex};
use porchr_core::{hub, plog, rpc};
use porchr_proto::rpc::{
    method, notify, AdoptParams, CreateParams, CreateResult, DeleteResult, ElicitationRespondParams, ElicitationRespondResult, PermissionRespondParams,
    PermissionRespondResult, PromptParams, PromptResult, RenameParams, SearchKind, SearchParams, SearchResult, SessionRef, SubscribeParams, SubscribeResult,
    FolderOrder, PermissionModeSetParams, PermissionModeSetResult, SpecSetParams, SpecSetResult,
};
use porchr_proto::{
    Decision, ElicitationAction, ElicitationProperty, ElicitationRequest, ElicitationValue, Event, EventBody, RawEvent, SessionInfo,
    SessionState,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::io::IsTerminal;
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

// clap 도움말은 번역 파일의 help.*. 글 언어는 Cli::parse 앞에서 고른다 (main)
#[derive(Subcommand)]
enum FlowCmd {
    // 흐름 목록 (만든 차례): 단계마다 이름·세션·상태
    #[command(about = t!("help.flow.ls").into_owned())]
    Ls {
        #[arg(long, help = t!("help.flow.json").into_owned())]
        json: bool,
    },
    // 흐름 하나: 단계마다 세션·보고 파일·넘김 상태
    #[command(about = t!("help.flow.show").into_owned())]
    Show {
        // 흐름 id나 그 단계 세션 id (앞 4글자 이상)
        #[arg(help = t!("help.flow.show.key").into_owned())]
        key: String,
        #[arg(long, help = t!("help.flow.json").into_owned())]
        json: bool,
    },
    // 흐름을 끝낸다 (흐름 보기의 끝 표시). 끝난 흐름에서는 에이전트가 넘기지 못한다
    #[command(about = t!("help.flow.end").into_owned())]
    End {
        // 흐름 id나 그 단계 세션 id (앞 4글자 이상)
        #[arg(help = t!("help.flow.show.key").into_owned())]
        key: String,
        // 끝낸 흐름을 다시 연다
        #[arg(long, help = t!("help.flow.end.reopen").into_owned())]
        reopen: bool,
    },
}

#[derive(Parser)]
#[command(name = "porchr", version, about = t!("help.about").into_owned())]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

// 명령·인자 설명은 `///`가 아니라 `#[command(about)]`·`#[arg(help)]`로 준다 (`///`는 clap이 긴 도움말로 집어 간다).
// 설명 원문은 locales/cli.yml
#[derive(Subcommand)]
enum Cmd {
    // 코어 데몬을 포그라운드로 띄운다 (다른 명령은 코어가 없으면 알아서 띄운다)
    #[command(about = t!("help.daemon").into_owned())]
    Daemon {
        // 이 코어를 띄운 클라이언트 (porchr-ui가 코어를 찾지 못해 띄울 때 `porchr-ui`): 그러면 마지막 porchr-ui가 닫힐 때 설정 [core] on_ui_quit을 따른다
        #[arg(long, hide = true, value_name = "CLIENT")]
        started_by: Option<String>,
    },
    // 코어가 돌고 있는지 본다
    #[command(about = t!("help.status").into_owned())]
    Status {
        // 기계가 읽는 JSON 한 줄 (설치 스크립트가 쓴다): {porchr, core: {running, version?, protocol?, agents?}, sessions?, inTurn?, socket, state}
        #[arg(long, help = t!("help.status.json").into_owned())]
        json: bool,
    },
    // 코어를 끈다. 돌고 있던 에이전트 프로세스도 끝난다
    #[command(about = t!("help.stop").into_owned())]
    Stop,
    // 새 세션을 만들고 세션 id를 출력한다
    #[command(about = t!("help.new").into_owned(), long_about = format!("{}\n\n{}", t!("help.new"), t!("help.new.more")))]
    New {
        // 에이전트가 일할 폴더 (없으면 지금 폴더). --agent-session과 쓰면 기록을 읽지 못해 시작 폴더를 모를 때만 쓴다
        #[arg(long, help = t!("help.new.cwd").into_owned())]
        cwd: Option<PathBuf>,
        // 에이전트 (claude, grok, antigravity). 안 주면 --parent의 에이전트, 아니면 설정 파일 default_agent → claude. --agent-session과 쓰면 claude
        #[arg(long, help = t!("help.new.agent").into_owned())]
        agent: Option<String>,
        // claude에 넘길 권한 모드 (acceptEdits, auto, bypassPermissions, manual, dontAsk, plan).
        // 안 주면 claude를 처음 띄울 때 설정 파일의 default_permission_mode → `porchr setup`의 답 → 없음(Claude 설정) 순서로 정한다
        #[arg(long, help = t!("help.new.permission_mode").into_owned())]
        permission_mode: Option<String>,
        // 이 세션(main)의 sub로 만든다
        #[arg(long, value_name = "SESSION", help = t!("help.new.parent").into_owned())]
        parent: Option<String>,
        // 이 세션의 에이전트에 넘길 모델 (그 CLI가 받는 이름: Claude `--model`). 안 주면 설정 파일 default_model → 없음(그 CLI 설정)
        #[arg(long, help = t!("help.new.model").into_owned())]
        model: Option<String>,
        // 이 세션의 에이전트에 넘길 effort (Claude low, medium, high, xhigh, max). 안 주면 설정 파일 default_effort → 없음
        #[arg(long, help = t!("help.new.effort").into_owned())]
        effort: Option<String>,
        // porchr 밖의 에이전트 세션을 이어받는다: id나 그 CLI가 그 이름으로 여는 이름. 폴더는 그 세션을 시작한 폴더
        #[arg(long, value_name = "ID|NAME", conflicts_with = "parent", help = t!("help.new.agent_session").into_owned())]
        agent_session: Option<String>,
        // 이어 가지 않고 fork해서 이어받는다 (다른 곳에서 열려 있을 때)
        #[arg(long, requires = "agent_session", help = t!("help.new.fork").into_owned())]
        fork: bool,
    },
    // 에이전트 CLI 자기 기록에 있는 세션 (이어받기 고르는 곳): 지금 폴더와 그 아래에서 시작한 것
    #[command(about = t!("help.agent_sessions").into_owned())]
    AgentSessions {
        // 폴더와 상관없이 모두
        #[arg(long, help = t!("help.agent_sessions.all").into_owned())]
        all: bool,
        // `agent_session.list` 결과(AgentSessionListResult) 그대로 JSON 한 줄
        #[arg(long, help = t!("help.agent_sessions.json").into_owned())]
        json: bool,
        #[arg(long, default_value = "claude")]
        agent: String,
    },
    // porchr 세션을 fork한다: 같은 폴더의 새 세션, 다음 질문 때 그 대화를 이어받은 새 대화로 뜬다. 새 세션 id를 출력한다
    #[command(about = t!("help.fork").into_owned())]
    Fork {
        // fork할 세션 (앞 4글자 이상)
        #[arg(help = t!("help.fork.session").into_owned())]
        session: String,
    },
    // 세션 목록
    #[command(about = t!("help.ls").into_owned())]
    Ls,
    // 세션에 질문을 보낸다
    #[command(about = t!("help.prompt").into_owned())]
    Prompt {
        // 세션 id (겹치지 않으면 앞 4글자 이상만 써도 된다)
        #[arg(help = t!("help.prompt.session").into_owned())]
        session: String,
        // 질문
        #[arg(required = true, num_args = 1.., help = t!("help.prompt.text").into_owned())]
        text: Vec<String>,
        // 질문에 붙일 그림 파일 (여러 번 써도 된다. 붙인 차례대로 Image #1, Image #2 …). 형식은 파일 머리로 (png·jpeg·gif·webp)
        #[arg(long = "image", value_name = "PATH", help = t!("help.prompt.image").into_owned())]
        images: Vec<PathBuf>,
        // 턴이 끝날 때까지 이벤트를 보여 준다
        #[arg(long, help = t!("help.prompt.wait").into_owned())]
        wait: bool,
        // --wait일 때 사람이 읽는 글(요약) 대신 JSON 줄(받은 것 전부)로 보여 준다
        #[arg(long, help = t!("help.prompt.json").into_owned())]
        json: bool,
    },
    // 세션에 글을 보낸다 (세션 우편함): 세션이 쉬면 그 글로 턴을 시작하고, 턴 중이면 그 턴이 끝난 뒤에 전한다
    #[command(about = t!("help.send").into_owned())]
    Send {
        // 받는 세션 (앞 4글자 이상)
        #[arg(help = t!("help.send.session").into_owned())]
        session: String,
        #[arg(required = true, num_args = 1.., help = t!("help.send.text").into_owned())]
        text: Vec<String>,
        // 이 세션의 에이전트가 보낸 글로 (MCP 도구를 붙이지 못하는 에이전트가 셸에서 부를 때). 없으면 보낸 이는 사용자
        #[arg(long, value_name = "SESSION", help = t!("help.send.from").into_owned())]
        from: Option<String>,
    },
    // 흐름의 이 단계를 다음 단계로 넘긴다: 사용자가 넘기면 묻지 않는다. 쉬는 세션이면 바로, 턴 중이면 그 턴이 끝난 뒤에
    // 같은 폴더에 새 main을 만들고 첫 글로 보고를 넣는다
    #[command(about = t!("help.handoff").into_owned())]
    Handoff {
        // 넘기는 단계 main 세션 (앞 4글자 이상)
        #[arg(help = t!("help.handoff.session").into_owned())]
        session: String,
        // 보고 (없으면 --file이나 --last)
        #[arg(num_args = 0.., help = t!("help.handoff.report").into_owned())]
        report: Vec<String>,
        // 보고를 이 파일에서 읽는다
        #[arg(long, conflicts_with_all = ["report", "last"], help = t!("help.handoff.file").into_owned())]
        file: Option<PathBuf>,
        // 보고 = 그 세션의 마지막 턴의 마지막 글 그대로
        #[arg(long, conflicts_with = "report", help = t!("help.handoff.last").into_owned())]
        last: bool,
        // 다음 단계 이름 (없으면 흐름 틀에서 다음)
        #[arg(long, value_name = "NAME", help = t!("help.handoff.next").into_owned())]
        next: Option<String>,
        // 이 세션이 아직 흐름에 없을 때 이 단계의 이름 (없으면 흐름 틀의 첫 단계)
        #[arg(long, value_name = "NAME", help = t!("help.handoff.step").into_owned())]
        step: Option<String>,
        // 다음 단계를 돌릴 에이전트 (없으면 이 단계의 에이전트)
        #[arg(long, value_name = "AGENT", help = t!("help.handoff.next_agent").into_owned())]
        next_agent: Option<String>,
        // 그 세션의 에이전트가 넘긴 것으로 (사용자에게 묻는다. porchr MCP 도구를 쓰지 못하는 에이전트가 자기 턴 안에서)
        #[arg(long, help = t!("help.handoff.agent").into_owned())]
        agent: bool,
        // 남은 백그라운드 작업을 두고 넘긴다 (에이전트가 넘길 때만 묻는 것이라 --agent와 같이)
        #[arg(long, requires = "agent", help = t!("help.handoff.leave_background_tasks").into_owned())]
        leave_background_tasks: bool,
    },
    // 흐름: 목록, 흐름 하나의 단계
    #[command(about = t!("help.flow").into_owned())]
    Flow {
        #[command(subcommand)]
        cmd: FlowCmd,
    },
    // 세션 이벤트를 출력한다 (기본: JSON 줄)
    #[command(about = t!("help.events").into_owned())]
    Events {
        session: String,
        // 이 seq 다음부터 (기본 0 = 처음부터)
        #[arg(long, default_value_t = 0, help = t!("help.events.after").into_owned())]
        after: u64,
        // 끝나지 않고 새 이벤트를 계속 받는다
        #[arg(short, long, help = t!("help.events.follow").into_owned())]
        follow: bool,
        // 사람이 읽는 글로 보여 준다. 요약이다 (생각은 한 줄, 도구 결과는 80자). 전부는 --text 없이 JSON 줄로 본다
        #[arg(long, help = t!("help.events.text").into_owned())]
        text: bool,
    },
    // CLI와 주고받은 원본을 저장된 줄 그대로 출력한다. 압축한 조각도 풀어서 차례대로. 코어 없이 파일을 읽는다
    #[command(about = t!("help.raw").into_owned())]
    Raw {
        // 세션 id 또는 앞부분 (4글자 이상)
        #[arg(help = t!("help.raw.session").into_owned())]
        session: String,
    },
    // 기다리는 권한 요청을 허용한다
    #[command(about = t!("help.allow").into_owned())]
    Allow {
        session: String,
        // 요청 id. 기다리는 요청이 하나면 안 써도 된다
        #[arg(long, help = t!("help.allow.request").into_owned())]
        request: Option<String>,
        // "이번 세션 동안 허용"을 고른다 (에이전트가 그 답을 줬을 때만)
        #[arg(long, help = t!("help.allow.for_session").into_owned())]
        for_session: bool,
    },
    // 기다리는 권한 요청을 거절한다
    #[command(about = t!("help.deny").into_owned())]
    Deny {
        session: String,
        #[arg(long)]
        request: Option<String>,
        // 에이전트에게 보여 줄 거절 이유
        #[arg(long, help = t!("help.deny.message").into_owned())]
        message: Option<String>,
    },
    // 에이전트의 질문에 답한다. 답은 질문 순서대로 쓴다 (여러 개 고르기는 "a,b", 건너뛰려면 "-")
    #[command(about = t!("help.answer").into_owned())]
    Answer {
        session: String,
        answers: Vec<String>,
        // 질문 id. 기다리는 질문이 하나면 안 써도 된다
        #[arg(long, help = t!("help.answer.request").into_owned())]
        request: Option<String>,
        // 답하지 않는다
        #[arg(long, conflicts_with = "answers", help = t!("help.answer.decline").into_owned())]
        decline: bool,
    },
    // 지금 도는 턴을 멈춘다 (에이전트 프로세스는 살아 있다)
    #[command(about = t!("help.cancel").into_owned())]
    Cancel { session: String },
    // 세션의 에이전트 프로세스를 끝낸다 (세션 기록은 남는다)
    #[command(about = t!("help.close").into_owned())]
    Close { session: String },
    // 세션의 agent spec(모델·effort·권한 모드)을 본다. 칸을 주면 바꾼다 (`session.spec.set`: porchr-ui의 모델·effort·권한 모드 창과 같은 길)
    #[command(about = t!("help.spec").into_owned(), long_about = format!("{}\n\n{}", t!("help.spec"), t!("help.spec.more")))]
    Spec {
        // 세션 id (앞 4글자 이상)
        #[arg(help = t!("help.spec.session").into_owned())]
        session: String,
        #[arg(long, help = t!("help.spec.model").into_owned())]
        model: Option<String>,
        #[arg(long, help = t!("help.spec.effort").into_owned())]
        effort: Option<String>,
        #[arg(long, help = t!("help.spec.permission_mode").into_owned())]
        permission_mode: Option<String>,
        // 보기는 {spec, permissionMode}, 바꾸기는 session.spec.set 결과(SpecSetResult) 그대로 JSON 한 줄
        #[arg(long, help = t!("help.spec.json").into_owned())]
        json: bool,
    },
    // 세션의 권한 모드를 바꾸고 바뀐 모드를 출력한다. 모드가 없으면 다음 모드 (porchr-ui Shift+Tab: `session.permission_mode.set`),
    // 있으면 그 모드 (`porchr spec --permission-mode`와 같은 길)
    #[command(about = t!("help.mode").into_owned())]
    Mode {
        // 세션 id (앞 4글자 이상)
        #[arg(help = t!("help.mode.session").into_owned())]
        session: String,
        // 바꿀 모드 (그 CLI의 이름, Claude Code manual(default) acceptEdits plan bypassPermissions auto dontAsk)
        #[arg(help = t!("help.mode.mode").into_owned())]
        mode: Option<String>,
        // session.permission_mode.set 결과(PermissionModeSetResult) 그대로 JSON 한 줄
        #[arg(long, help = t!("help.mode.json").into_owned())]
        json: bool,
    },
    // 세션 이름을 바꾼다 (claude에도 알린다): 사용자가 정한 이름은 자동 이름(claude가 지은 세션 제목)보다 늘 이긴다. 이름 없이 부르면 자동 이름으로 되돌린다 (자동 이름이 없으면 이름 없음).
    // 새 이름을 출력한다
    #[command(about = t!("help.rename").into_owned())]
    Rename {
        // 세션 id (앞 4글자 이상)
        #[arg(help = t!("help.rename.session").into_owned())]
        session: String,
        // 새 이름 (띄어 쓴 말은 한 칸으로 잇는다)
        #[arg(num_args = 0.., help = t!("help.rename.title").into_owned())]
        title: Vec<String>,
    },
    // 세션을 지운다: 에이전트를 멈추고 세션 기록을 휴지통(상태 폴더의 trash/)으로 옮긴다.
    // 되살리기는 `porchr trash restore`. Claude Code 자신의 기록은 건드리지 않는다
    // 휴지통: 지운 세션의 목록(이름·지운 때·크기)과 전체 크기. 하위 명령으로 되살리기·비우기
    #[command(about = t!("help.trash").into_owned())]
    Trash {
        #[command(subcommand)]
        cmd: Option<TrashCmd>,
        // `trash.list` 결과(TrashListResult) 그대로 JSON 한 줄
        #[arg(long, help = t!("help.trash.json").into_owned())]
        json: bool,
    },
    #[command(about = t!("help.rm").into_owned())]
    Rm {
        #[arg(required = true)]
        sessions: Vec<String>,
        // main을 지울 때 그 sub는 남기고 main으로 올린다 (기본은 같이 지운다)
        #[arg(long, help = t!("help.rm.keep_subs").into_owned())]
        keep_subs: bool,
    },
    // 세션을 넘어 찾는다 (질문·답·생각·도구 제목·질문 창·에이전트 출력·받은 글). 글자 그대로, 대소문자는 가리지 않는다.
    // 띄어 쓴 말은 모두 든 것, "오른쪽 창"처럼 따옴표로 묶으면 띄어쓰기까지 한 말. 최신 순
    //
    // 결과의 `id:seq`는 `porchr ui <id> --seq <n>`으로 그 메시지에서 연다 (porchr-ui 안에서는 세션 찾기 창, porchr-nvim은 `<leader>sg`)
    #[command(about = t!("help.search").into_owned(), long_about = format!("{}\n\n{}", t!("help.search"), t!("help.search.more")))]
    Search {
        // 찾을 말
        #[arg(required = true, num_args = 1.., help = t!("help.search.words").into_owned())]
        words: Vec<String>,
        // 지금 폴더와 그 아래에서 일한 세션만
        #[arg(long, conflicts_with = "cwd", help = t!("help.search.here").into_owned())]
        here: bool,
        // 이 폴더와 그 아래에서 일한 세션만
        #[arg(long, help = t!("help.search.cwd").into_owned())]
        cwd: Option<PathBuf>,
        // 이 세션만 (앞 4글자 이상)
        #[arg(long, help = t!("help.search.session").into_owned())]
        session: Option<String>,
        // 이 종류만 (여럿은 쉼표로): user, agent, thought, tool, ask, output, message
        #[arg(long, value_delimiter = ',', help = t!("help.search.kind").into_owned())]
        kind: Vec<String>,
        // 최대 결과 수 (기본 200)
        #[arg(long, help = t!("help.search.limit").into_owned())]
        limit: Option<usize>,
        // 결과마다 JSON 한 줄 (fzf·jq로 잇는다)
        #[arg(long, help = t!("help.search.json").into_owned())]
        json: bool,
    },
    // 에이전트마다 가장 최근 구독 사용률: 어느 세션에서든 에이전트 CLI가 마지막으로 알린 값. 코어가 모은다
    #[command(about = t!("help.usage").into_owned())]
    Usage {
        // `usage.get` 결과(UsageResult) 그대로 JSON 한 줄
        #[arg(long, help = t!("help.usage.json").into_owned())]
        json: bool,
    },
    // 새 세션을 어떤 권한 모드로 띄울지 고른다 (처음 실행 창. porchr-ui의 창·porchr-nvim `<leader>ap`와 같은 답).
    // 순서: 세션 옵션(new --permission-mode) > 설정 파일 [claude] default_permission_mode > 이 답 > 없음(claude 자기 설정)
    #[command(about = t!("help.setup").into_owned())]
    Setup {
        #[arg(long, default_value = "claude")]
        agent: String,
        // 묻지 않고 바로 고른다: manual | auto | bypass (다른 모드는 설정 파일이나 new --permission-mode로)
        #[arg(long, help = t!("help.setup.permission_mode").into_owned())]
        permission_mode: Option<String>,
        // 조작 플러그인(UI의 키 조작을 맡는 플러그인) 답을 남긴다: porchr-nvim, porchr-code.keymap … 코어는 이름만 남긴다
        #[arg(long, value_name = "NAME", help = t!("help.setup.keymap").into_owned())]
        keymap: Option<String>,
    },
    // 에이전트 CLI의 로그인을 이 터미널에서 돌린다 (Claude Code: `claude auth login`, 뒤 인자는 그대로). 환경은 코어가 띄우는 claude와
    // 같은 규칙. 성공하면 코어가 떠 있을 때 로그인을 다시 보게 한다 (코어는 띄우지 않는다)
    #[command(about = t!("help.login").into_owned())]
    Login {
        #[arg(long, default_value = "claude", help = t!("help.login.agent").into_owned())]
        agent: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, help = t!("help.login.args").into_owned())]
        args: Vec<String>,
    },
    // 색인을 지우고 세션 기록(원본)에서 다시 만든다. 코어가 꺼져 있어야 한다
    #[command(about = t!("help.reindex").into_owned())]
    Reindex,
    // porchr MCP 서버 (세션 조율·흐름 도구). 코어가 에이전트를 띄울 때 붙인다. 사람이 부르는 명령이 아니다
    #[command(hide = true, about = t!("help.mcp").into_owned())]
    Mcp {
        #[arg(long)]
        session: String,
        // 코어 소켓
        #[arg(long, help = t!("help.mcp.socket").into_owned())]
        socket: PathBuf,
        // 이 서버를 띄운 에이전트 프로세스의 실행 id. 요청에 실어 코어가 그 프로세스가 지금 붙은 세션으로 보낸다
        #[arg(long, help = t!("help.mcp.launch").into_owned())]
        launch: Option<String>,
        // sub 세션의 서버: session_spawn을 내놓지 않는다 (깊이는 한 단계)
        #[arg(long, help = t!("help.mcp.sub").into_owned())]
        sub: bool,
        // 화면 도구(ui_view·ui_open)를 내놓는다 (설정 [ui_tools] enabled)
        #[arg(long, help = t!("help.mcp.ui_tools").into_owned())]
        ui_tools: bool,
        // 띄운 sub의 결과가 저절로 가지 않는다 (설정 [orchestration] notify_parent = false, 또는 main이 띄우지 않은 sub)
        #[arg(long, help = t!("help.mcp.no_sub_reports").into_owned())]
        no_sub_reports: bool,
        // 캔버스 폴더: 안내 글에 캔버스 자리와 쓰는 때를 넣는다 (없으면 캔버스 안내 없음)
        #[arg(long, help = t!("help.mcp.canvas").into_owned())]
        canvas: Option<String>,
        // 늘 고쳐 둘 캔버스 (JSON `[{"name", "desc"}]`, main만)
        #[arg(long, requires = "canvas", help = t!("help.mcp.canvas_keep").into_owned())]
        canvas_keep: Option<String>,
        // sub·흐름의 다음 단계에 고를 수 있는 에이전트 (쉼표로, 둘 이상일 때만): session_spawn·flow_handoff에 에이전트 칸을 넣는다
        #[arg(long, value_delimiter = ',', help = t!("help.mcp.agents").into_owned())]
        agents: Vec<String>,
    },
    // 깐 방법대로 새 릴리스로 올린다. 도는 코어는 묻지 않고 끄지 않는다
    #[command(about = t!("help.update").into_owned())]
    Update {
        // 깐 판과 최신 판만 보인다 (아무것도 바꾸지 않는다)
        #[arg(long, help = t!("help.update.check").into_owned())]
        check: bool,
    },
    // UI를 띄운다 (porchr-ui를 실행한다. 인자는 모두 그대로 넘긴다: help.ui)
    #[command(about = t!("help.ui").into_owned())]
    Ui {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand)]
enum TrashCmd {
    // 휴지통의 세션 하나를 되살린다 (코어를 켠 채로). 부모가 없으면 main으로
    #[command(about = t!("help.trash.restore").into_owned())]
    Restore {
        // 휴지통 항목: 목록의 첫 칸(보통 세션 id) 또는 겹치지 않는 앞부분 (4글자 이상)
        #[arg(help = t!("help.trash.entry").into_owned())]
        entry: String,
    },
    // 휴지통을 비운다: 항목 하나나 --all로 전부. 되돌릴 수 없다
    #[command(about = t!("help.trash.empty").into_owned())]
    Empty {
        #[arg(required_unless_present = "all", conflicts_with = "all", help = t!("help.trash.entry").into_owned())]
        entry: Option<String>,
        #[arg(long, help = t!("help.trash.all").into_owned())]
        all: bool,
    },
}

#[tokio::main]
async fn main() {
    // 글 언어: 설정 파일 맨 위 lang (로케일은 보지 않는다). `--help`도 그 언어로 보이게 parse 앞에서 고른다.
    // 경로를 모르면(HOME이 없는 등) 영어 그대로
    let lang_warning = Paths::from_env().ok().and_then(|p| porchr_client::lang::apply(&p.config));
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            // `--help`·인자 오류에서도 왜 영어인지 알린다
            if let Some(w) = &lang_warning {
                eprintln!("porchr: {w}");
            }
            e.exit()
        }
    };
    // 데몬은 코어가 설정 파일을 읽을 때 기록에 남기고, MCP 서버의 말은 모두 Claude에게 간다
    if let Some(w) = lang_warning.filter(|_| !matches!(cli.cmd, Cmd::Daemon { .. } | Cmd::Mcp { .. })) {
        eprintln!("porchr: {w}");
    }
    if !matches!(cli.cmd, Cmd::Daemon { .. } | Cmd::Mcp { .. }) {
        // CLI 명령은 `| head`, `| grep -q`처럼 파이프가 먼저 닫혀도 panic 없이 조용히 끝난다.
        // 데몬은 그대로 둔다 (Rust 기본값: SIGPIPE 무시). 소켓 쓰기 오류로 죽으면 안 된다
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }
    if let Err(e) = run(cli).await {
        eprintln!("porchr: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    // MCP 서버는 코어 소켓만 쓴다 (에이전트가 띄우므로 환경 변수가 적을 수 있다)
    if let Cmd::Mcp { session, socket, launch, sub, ui_tools, no_sub_reports, canvas, canvas_keep, agents } = cli.cmd {
        // MCP 서버가 하는 말(안내 글·도구 설명·결과·오류)은 모두 Claude에게 간다: 늘 영어
        porchr_client::lang::set(porchr_client::lang::Lang::En);
        // 읽지 못한 keep은 버리고 캔버스 안내는 준다 (표준 에러는 claude의 MCP 기록에 남는다)
        let keep = match canvas_keep.as_deref().map(serde_json::from_str::<Vec<porchr_core::config::KeepCanvas>>) {
            Some(Err(e)) => {
                eprintln!("porchr mcp: --canvas-keep: {e}");
                vec![]
            }
            Some(Ok(k)) => k,
            None => vec![],
        };
        let canvas = canvas.map(|dir| porchr_core::mcp::CanvasGuide { dir, keep });
        let guide = porchr_core::mcp::GuideFor { sub, ui: ui_tools, reports: !no_sub_reports };
        return porchr_core::mcp::serve_stdio(session, socket, launch, guide, canvas, agents).await;
    }
    let paths = Paths::from_env()?;
    match cli.cmd {
        Cmd::Mcp { .. } => unreachable!("위에서 다뤘다"),
        Cmd::Daemon { started_by } => run_daemon(paths, started_by.as_deref() == Some(porchr_proto::rpc::UI_CLIENT)).await,
        Cmd::Status { json } => cmd_status(&paths, json).await,
        Cmd::Stop => cmd_stop(&paths).await,
        Cmd::New { agent_session: Some(key), agent, permission_mode, fork, cwd, model, effort, .. } => {
            // 기록을 읽지 못할 때만 쓰는 시작 폴더 (절대 경로로)
            let cwd = cwd.map(|c| fs::canonicalize(&c).with_context(|| t!("cli.no_folder", path = c.display()))).transpose()?;
            let cwd = cwd.map(|c| c.to_string_lossy().into_owned());
            cmd_adopt(&paths, AdoptParams { agent: agent.unwrap_or_else(|| porchr_core::config::DEFAULT_AGENT.into()), agent_session: key, fork, permission_mode, cwd, model, effort }).await
        }
        Cmd::AgentSessions { all, json, agent } => cmd_agent_sessions(&paths, agent, all, json).await,
        Cmd::Fork { session } => {
            let mut c = Client::connect(&paths, true).await?;
            let r: porchr_proto::rpc::ForkResult = c.call_as(method::SESSION_FORK, SessionRef { session_id: session }).await?;
            println!("{}", r.session_id);
            Ok(())
        }
        Cmd::New { cwd, agent, permission_mode, parent, model, effort, .. } => {
            let cwd = cwd.unwrap_or_else(|| PathBuf::from("."));
            let cwd = fs::canonicalize(&cwd).with_context(|| t!("cli.no_folder", path = cwd.display()))?;
            let mut c = Client::connect(&paths, true).await?;
            let mut agent = agent.unwrap_or_default();
            // 빈 이름(부모의 에이전트, 기본 에이전트)을 모르는 옛 코어: 판을 올리고 아직 다시 띄우지 않았다. 거기에는 claude뿐이다
            if agent.is_empty() && c.hello(porchr_proto::rpc::CLI_CLIENT).await.is_ok_and(|h| h.agents == [porchr_core::config::DEFAULT_AGENT]) {
                agent = porchr_core::config::DEFAULT_AGENT.into();
            }
            let r: CreateResult = c
                .call_as(method::SESSION_CREATE, CreateParams {
                    agent,
                    cwd: cwd.to_string_lossy().into_owned(),
                    permission_mode,
                    parent_session_id: parent,
                    model,
                    effort,
                })
                .await?;
            println!("{}", r.session_id);
            Ok(())
        }
        Cmd::Ls => cmd_ls(&paths).await,
        Cmd::Setup { agent, permission_mode, keymap } => cmd_setup(&paths, agent, permission_mode, keymap).await,
        Cmd::Prompt { session, text, images, wait, json } => cmd_prompt(&paths, session, text.join(" "), &images, wait, json).await,
        Cmd::Events { session, after, follow, text } => cmd_events(&paths, session, after, follow, text).await,
        Cmd::Send { session, text, from } => cmd_send(&paths, session, text.join(" "), from).await,
        Cmd::Handoff { session, report, file, last, next, step, next_agent, agent, leave_background_tasks } => cmd_handoff(&paths, session, report, file, last, next, step, next_agent, agent, leave_background_tasks).await,
        Cmd::Flow { cmd: FlowCmd::Ls { json } } => cmd_flow_ls(&paths, json).await,
        Cmd::Flow { cmd: FlowCmd::Show { key, json } } => cmd_flow_show(&paths, key, json).await,
        Cmd::Flow { cmd: FlowCmd::End { key, reopen } } => cmd_flow_end(&paths, key, reopen).await,
        Cmd::Raw { session } => cmd_raw(&paths, &session),
        Cmd::Allow { session, request, for_session } => {
            let option = for_session.then(|| "allow_session".to_string());
            cmd_respond(&paths, session, request, Decision::Allow, option, None).await
        }
        Cmd::Deny { session, request, message } => cmd_respond(&paths, session, request, Decision::Deny, None, message).await,
        Cmd::Answer { session, answers, request, decline } => cmd_answer(&paths, session, answers, request, decline).await,
        Cmd::Cancel { session } => {
            let mut c = connect_named(&paths, false).await?;
            c.call(method::SESSION_CANCEL, SessionRef { session_id: session }).await?;
            println!("{}", t!("cli.cancel.sent"));
            Ok(())
        }
        Cmd::Close { session } => {
            let mut c = Client::connect(&paths, false).await?;
            c.call(method::SESSION_CLOSE, SessionRef { session_id: session }).await?;
            Ok(())
        }
        Cmd::Spec { session, model, effort, permission_mode, json } => cmd_spec(&paths, session, SpecSetParams { session_id: String::new(), model, effort, permission_mode }, json).await,
        Cmd::Mode { session, mode, json } => cmd_mode(&paths, session, mode, json).await,
        Cmd::Rename { session, title } => {
            // 프로세스가 있으면 코어가 에이전트 CLI에도 이름을 알린다 (입력 줄): hello로 이름을 알린다
            let mut c = connect_named(&paths, true).await?;
            let title = (!title.is_empty()).then(|| title.join(" "));
            let i: SessionInfo = c.call_as(method::SESSION_RENAME, RenameParams { session_id: session, title }).await?;
            match i.title {
                Some(t) => println!("{t}"),
                None => println!("{}", t!("cli.rename.untitled")),
            }
            Ok(())
        }
        Cmd::Rm { sessions, keep_subs } => cmd_rm(&paths, sessions, keep_subs).await,
        Cmd::Trash { cmd: None, json } => cmd_trash_list(&paths, json).await,
        Cmd::Trash { cmd: Some(TrashCmd::Restore { entry }), .. } => cmd_trash_restore(&paths, entry).await,
        Cmd::Trash { cmd: Some(TrashCmd::Empty { entry, all }), .. } => cmd_trash_empty(&paths, entry, all).await,
        Cmd::Search { words, here, cwd, session, kind, limit, json } => cmd_search(&paths, words, here, cwd, session, kind, limit, json).await,
        Cmd::Reindex => cmd_reindex(&paths).await,
        Cmd::Usage { json } => cmd_usage(&paths, json).await,
        Cmd::Login { agent, args } => cmd_login(&paths, &agent, &args).await,
        Cmd::Update { check } => update::run(&paths, check).await,
        Cmd::Ui { args } => {
            use std::os::unix::process::CommandExt;
            let bin = porchr_client::porchr_ui_bin();
            let err = std::process::Command::new(&bin).args(args).exec();
            if err.kind() == std::io::ErrorKind::NotFound {
                bail!("{}", t!("cli.ui.missing"));
            }
            bail!("{}", t!("cli.ui.exec_failed", bin = bin.display(), error = err))
        }
    }
}

/// `porchr login`: 에이전트 CLI의 로그인을 이 터미널에서 그대로 (Claude Code `claude auth login`). 자식으로 띄워 끝나기를 기다린다: 표준
/// 입출력과 폴더는 그대로 물려주고, 기다리는 동안 이 프로세스는 Ctrl+C·Ctrl+\를 무시한다 (그 명령만 받는다). 종료 코드는 그 명령의 것
/// 그대로이고, 그 명령이 신호로 끝났으면 이 프로세스도 같은 신호로 끝난다 (띄운 쪽이 exec 때처럼 신호 종료를 본다). 환경은 코어가 띄우는 claude와 같은 규칙이고, 설정 파일을 읽지 못하면 코어처럼 `pass_env` 없이. 무엇을
/// 띄우는지(빼는 환경 변수 이름도) 표준 에러에 한 줄 남긴다. 성공하면 코어가 떠 있을 때 로그인을 다시 보게 한다 (`agents.check`: 로그인했으면
/// 코어가 모델 목록을 받는다). 코어는 띄우지 않는다
async fn cmd_login(paths: &Paths, agent: &str, args: &[String]) -> Result<()> {
    use std::os::unix::process::ExitStatusExt;
    let pass_env = match porchr_core::config::load(&paths.config) {
        Ok(c) => c.agent(agent).pass_env,
        Err(e) => {
            eprintln!("porchr: {}", t!("cli.login.config_unreadable", error = format!("{e:#}")));
            vec![]
        }
    };
    let all = adapters();
    let Some(a) = all.iter().find(|a| a.name() == agent) else {
        let names: Vec<&str> = all.iter().filter(|a| a.login_command(&[], &[]).is_some()).map(|a| a.name()).collect();
        bail!("{}", t!("cli.login.unknown_agent", agent = agent, agents = names.join(", ")));
    };
    let bin = a.command();
    let Some(mut login) = a.login_command(&pass_env, args) else { bail!("{}", t!("cli.login.no_command", agent = agent)) };
    if login.env_removed.is_empty() {
        eprintln!("porchr: {}", t!("cli.login.run", command = login.shown));
    } else {
        eprintln!("porchr: {}", t!("cli.login.run_removed", command = login.shown, names = login.env_removed.join(" ")));
    }
    let mut child = match login.command.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!("{}", t!("cli.login.missing", name = a.display_name(), bin = bin)),
        Err(e) => bail!("{}", t!("cli.login.exec_failed", bin = bin, error = e)),
    };
    // 띄운 뒤에 무시한다: 무시한 신호는 자식에게 물려 들어가니 (띄우기 전에 무시하면 그 명령도 Ctrl+C를 받지 못한다)
    let quiet = IgnoreInterrupts::now();
    let status = tokio::task::spawn_blocking(move || child.wait()).await;
    drop(quiet);
    let status = status.context("wait")?.with_context(|| t!("cli.login.exec_failed", bin = bin, error = "wait"))?;
    if status.success() {
        tell_core_logged_in(paths, agent).await;
        return Ok(());
    }
    if let Some(sig) = status.signal() {
        die_by(sig);
    }
    std::process::exit(status.code().unwrap_or(1))
}

/// 이 프로세스를 그 신호로 끝낸다: 처리기를 기본으로 되돌리고 자기에게 보낸다 (기본 처리가 끝내기가 아닌 신호면 128+신호로 끝낸다)
fn die_by(sig: i32) -> ! {
    // SAFETY: 이 프로세스의 그 신호 처리를 기본으로 되돌리고 자기에게 보낸다 (끝내려는 것이다)
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::kill(libc::getpid(), sig);
    }
    std::thread::sleep(Duration::from_millis(100));
    std::process::exit(128 + sig)
}

/// 기다리는 동안 Ctrl+C(SIGINT)·Ctrl+\(SIGQUIT)를 무시하고, 버려지면 전대로 되돌린다
struct IgnoreInterrupts {
    int: libc::sighandler_t,
    quit: libc::sighandler_t,
}

impl IgnoreInterrupts {
    fn now() -> Self {
        // SAFETY: 이 프로세스의 두 신호 처리만 바꾼다 (전 값은 되돌리려고 쥔다)
        unsafe { Self { int: libc::signal(libc::SIGINT, libc::SIG_IGN), quit: libc::signal(libc::SIGQUIT, libc::SIG_IGN) } }
    }
}

impl Drop for IgnoreInterrupts {
    fn drop(&mut self) {
        // SAFETY: 쥐어 둔 전 값으로 되돌린다
        unsafe {
            libc::signal(libc::SIGINT, self.int);
            libc::signal(libc::SIGQUIT, self.quit);
        }
    }
}

/// 로그인이 성공했다고 코어에 알린다: 코어가 떠 있으면 로그인을 다시 보고, 로그인했으면 뒤에서 모델 목록을 받는다 (`agents.check`). 코어가
/// 없으면 띄우지 않고 넘어간다. 다시 본 로그인을 한 줄 남긴다 (알리지 못했으면 그 까닭: 로그인은 이미 됐다)
async fn tell_core_logged_in(paths: &Paths, agent: &str) {
    let Ok(mut c) = Client::connect(paths, false).await else { return };
    let params = porchr_proto::rpc::AgentCheckParams { agent: agent.to_string() };
    let r = tokio::time::timeout(Duration::from_secs(15), c.call_as::<_, porchr_proto::rpc::AgentStatus>(method::AGENTS_CHECK, params)).await;
    match r {
        Ok(Ok(s)) => match s.login {
            Some(true) => eprintln!("porchr: {}", t!("cli.login.core_logged_in")),
            Some(false) => eprintln!("porchr: {}", t!("cli.login.core_logged_out")),
            None => eprintln!("porchr: {}", t!("cli.login.core_unknown")),
        },
        Ok(Err(e)) => eprintln!("porchr: {}", t!("cli.login.core_check_failed", error = format!("{e:#}"))),
        Err(_) => eprintln!("porchr: {}", t!("cli.login.core_check_failed", error = "timeout")),
    }
}

/// 소켓 자리를 쥔다. 소켓 옆 잠금 파일(`core.sock.lock`)을 코어가 사는 동안 쥔다: 상태 폴더가 달라도 같은 소켓을
/// 쓰려는 코어는 여기서 그만둔다 (소켓을 지우면 도는 코어에 UI·MCP 누구도 닿지 못한다). 쥐었으면 남은 소켓(깨진 symlink도)은 죽은
/// 코어가 남긴 것이라 지운다. 붙어 보지 않는다: 동시에 뜬 두 코어·받지 못하는 멈춘 코어·Linux에서 끝없이 기다리는 connect를
/// 잘못 다루지 않게
fn claim_socket(path: &std::path::Path) -> Result<std::fs::File> {
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    let lock = OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path)?;
    if lock.try_lock().is_err() {
        bail!("{}", t!("cli.daemon.socket_in_use", path = path.display()));
    }
    if fs::symlink_metadata(path).is_ok() {
        fs::remove_file(path)?;
    }
    Ok(lock)
}

/// 잠금을 다른 코어가 쥐었다. 그 코어가 이 소켓의 코어이고(잠금 파일에 적은 소켓이 같고 소켓 파일이 있다) 소켓으로 받지 않으면 끄는 중이다
/// (소켓을 닫고 에이전트를 닫는 중: drain으로 스스로 꺼지는 코어를 porchr-ui가 곧바로 다시 띄웠다): 잠금을 놓을 때까지 [`PREVIOUS_CORE_WAIT`]만큼
/// 기다린다. 다른 소켓의 코어(같은 상태 폴더를 다른 `PORCHR_SOCKET`으로), 소켓을 적지 않은 옛 코어, 받거나 1초 안에 답하지 않는 코어면 바로 그만둔다
async fn wait_previous_core(paths: &Paths, lock: &std::fs::File) -> Result<()> {
    let holder = fs::read(paths.lock_file()).unwrap_or_default();
    let same_socket = !holder.is_empty() && holder == paths.socket.as_os_str().as_encoded_bytes() && fs::symlink_metadata(&paths.socket).is_ok();
    let running = !same_socket || matches!(tokio::time::timeout(Duration::from_secs(1), tokio::net::UnixStream::connect(&paths.socket)).await, Ok(Ok(_)) | Err(_));
    if running {
        bail!("{}", t!("cli.daemon.locked", path = paths.lock_file().display()));
    }
    eprintln!("porchr: {}", t!("cli.daemon.waiting_previous", path = paths.lock_file().display()));
    let deadline = std::time::Instant::now() + PREVIOUS_CORE_WAIT;
    while std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if lock.try_lock().is_ok() {
            return Ok(());
        }
    }
    bail!("{}", t!("cli.daemon.locked", path = paths.lock_file().display()))
}

/// 끄는 중인 앞 코어가 잠금을 놓기를 기다리는 가장 긴 때 (에이전트 프로세스를 하나씩 닫는다)
const PREVIOUS_CORE_WAIT: Duration = Duration::from_secs(60);

/// 색인을 연다. 열지 못하면 색인 없이 돈다 (느려질 뿐이다)
fn open_index(paths: &Paths) -> Arc<dyn Index> {
    match porchr_index_sqlite::SqliteIndex::open(&paths.index_db()) {
        Ok(i) => Arc::new(i),
        Err(e) => {
            plog!("{}", t!("cli.index_open_failed", path = paths.index_db().display(), error = format!("{e:#}")));
            Arc::new(NoIndex)
        }
    }
}

async fn run_daemon(paths: Paths, started_by_ui: bool) -> Result<()> {
    paths.ensure_dirs()?;
    let lock = OpenOptions::new().create(true).truncate(false).write(true).open(paths.lock_file())?;
    if lock.try_lock().is_err() {
        wait_previous_core(&paths, &lock).await?;
    }
    // 잠금 파일에 이 코어의 소켓을 적는다: 다음 코어가 "같은 소켓의 코어가 끄는 중"일 때만 기다리게 (`wait_previous_core`)
    {
        use std::io::Write;
        let _ = lock.set_len(0).and_then(|_| (&lock).write_all(paths.socket.as_os_str().as_encoded_bytes()));
    }
    let socket_lock = claim_socket(&paths.socket)?;
    let listener = tokio::net::UnixListener::bind(&paths.socket)
        .with_context(|| t!("cli.daemon.socket_failed", path = paths.socket.display()))?;
    fs::set_permissions(&paths.socket, fs::Permissions::from_mode(0o600))?;
    // 여기부터 코어 기록(panic 글도)은 뒤 스레드가 쓴다: 띄운 터미널이 받지 않아도 코어가 멈추지 않는다
    porchr_core::log::use_background_writer();
    let served = serve_daemon(&paths, listener, started_by_ui).await;
    // 끝내는 차례: 기록을 비우고 → 소켓을 지우고 → 바로 잠금을 놓는다 (`porchr stop`은 소켓이 없어지면 끝난 것으로
    // 보고, 곧이어 뜨는 코어가 잠금에 막히지 않게). 오류로 끝나도 같은 차례로, 오류 글도 뒤 스레드로 (그 자리에서 쓰면 막힌 터미널에
    // 잠금을 쥔 채 멈출 수 있다)
    if let Err(e) = &served {
        plog!("porchr: {e:#}");
    }
    porchr_core::log::flush(std::time::Duration::from_secs(2));
    let _ = fs::remove_file(&paths.socket);
    drop(socket_lock);
    drop(lock);
    if served.is_err() {
        std::process::exit(1);
    }
    Ok(())
}

/// 이 porchr가 띄울 수 있는 에이전트
fn adapters() -> Vec<Arc<dyn AgentAdapter>> {
    let mut all: Vec<Arc<dyn AgentAdapter>> = vec![Arc::new(porchr_claude::ClaudeAdapter::from_env()), Arc::new(porchr_acp::AcpAdapter::new(porchr_acp::Grok::from_env())), Arc::new(porchr_acp::AcpAdapter::new(porchr_acp::Antigravity::from_env()))];
    // 시험용 ACP 에이전트 (tests/fake_acp.py)
    if let Ok(bin) = std::env::var("PORCHR_TEST_ACP_BIN") {
        all.push(Arc::new(porchr_acp::AcpAdapter::new(porchr_acp::TestFlavor { bin })));
    }
    all
}

/// 소켓을 연 코어가 하는 일: 허브를 띄우고, 끝 신호까지 받고, 에이전트와 원본 정리를 끝낸다
async fn serve_daemon(paths: &Paths, listener: tokio::net::UnixListener, started_by_ui: bool) -> Result<()> {
    let adapters = adapters();
    let claude_bin = adapters.iter().find(|a| a.name() == "claude").map(|a| a.command()).unwrap_or_default();
    // 열린 파일 soft 한도를 hard까지 올린다 (porchr#31): claude마다 파이프·기록 파일·MCP 연결을 쥐어, 터미널이 준 한도로는 수십 개에 닿는다
    porchr_core::limits::raise_open_files_at_start();
    let hub = hub::Hub::load(paths.clone(), adapters, open_index(paths))?;
    // 에이전트에 porchr MCP 서버(세션 조율·흐름 도구)를 붙인다: 이 바이너리의 `porchr mcp`
    match std::env::current_exe() {
        Ok(exe) => hub.enable_mcp(exe),
        Err(e) => plog!("{}", t!("cli.daemon.no_exe", error = e)),
    }
    hub.spawn_config_watch();
    // porchr-ui가 띄운 코어: 마지막 porchr-ui가 닫힐 때 [core] on_ui_quit. 일하는 동안 잠자기 막기, drain
    if started_by_ui {
        hub.set_started_by_ui();
    }
    hub.spawn_lifecycle_watch();
    // 에이전트 CLI 확인 (판·로그인, 목록이 없거나 판이 바뀌었으면 세션 없이 모델 목록): 뒤에서, 기다리지 않는다
    hub.spawn_agent_checks();
    // 지난 코어가 지우다 꺼진 세션을 마저 지운다 (porchr#25). 그 세션에는 우편함 글을 전하지 않는다
    hub.resume_deletes();
    // 지난 코어가 끝날 때 우편함에서 기다리던 글을 전한다. MCP 서버를 붙인 뒤에 (띄우는 claude에 붙도록)
    // 지난 코어가 끝날 때 승인한 흐름 넘기기의 다음 단계를 먼저 띄운다 (그 첫 글은 우편함으로 간다)
    hub.resume_flows();
    hub.deliver_waiting();
    // 검색 색인: 지난번 뒤에 쌓인 것(색인을 지웠거나 스키마가 바뀌었으면 전부)을 뒤에서 넣는다
    hub.spawn_search_catch_up();
    let raw_maintenance = hub.spawn_raw_maintenance();
    let (version, protocol, pid) = (env!("CARGO_PKG_VERSION"), porchr_proto::PROTOCOL_VERSION, std::process::id());
    let started = t!("cli.daemon.started", version = version, protocol = protocol, pid = pid, socket = paths.socket.display(), sessions = hub.session_count(), claude = claude_bin);
    plog!("{started}");
    if started_by_ui {
        plog!("{}", t!("cli.daemon.started_by_ui"));
    }
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        r = rpc::serve(hub.clone(), listener) => r?,
        _ = tokio::signal::ctrl_c() => plog!("{}", t!("cli.daemon.ctrl_c")),
        _ = term.recv() => plog!("{}", t!("cli.daemon.sigterm")),
    }
    hub.shutdown_all().await;
    // 원본 정리가 끝난 뒤에야 (돌아가서) 소켓을 지우고 잠금을 놓는다 (다음 코어와 같이 압축하지 않게)
    hub.stop_raw_maintenance(raw_maintenance).await;
    plog!("{}", t!("cli.daemon.stopped"));
    Ok(())
}

/// 원본을 저장된 줄 그대로 (조각 차례대로). 세션은 세션 폴더 이름(id)이나 겹치지 않는 앞부분으로 찾는다
fn cmd_raw(paths: &Paths, key: &str) -> Result<()> {
    use std::io::Write;
    // 세션 폴더 이름만 받는다 (`../x`·절대 경로로 세션 폴더 밖을 읽지 않게)
    if key.is_empty() || key.starts_with('.') || key.contains('/') {
        bail!("{}", t!("cli.raw.bad_key", key = key));
    }
    let dir = paths.sessions_dir();
    let exact = dir.join(key);
    let found = if key.len() >= 4 && exact.is_dir() {
        exact
    } else {
        let mut hits: Vec<std::path::PathBuf> = match fs::read_dir(&dir) {
            Ok(rd) => rd.flatten().map(|e| e.path()).filter(|p| p.is_dir() && key.len() >= 4 && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(key))).collect(),
            Err(_) => vec![],
        };
        match hits.len() {
            1 => hits.remove(0),
            0 => bail!("{}", t!("cli.raw.not_found", key = key)),
            _ => bail!("{}", t!("cli.raw.ambiguous", key = key)),
        }
    };
    let out = std::io::stdout();
    let mut out = std::io::BufWriter::new(out.lock());
    let r = porchr_core::raw::for_each_line(&found, |line| {
        out.write_all(line)?;
        out.write_all(b"\n")?;
        Ok(())
    });
    match r.and_then(|_| out.flush().map_err(Into::into)) {
        // `| head`로 끊으면 조용히 끝낸다
        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) => Ok(()),
        r => r,
    }
}

/// 입력을 보내는 명령(질문, 답, 멈추기, 이름 바꾸기)의 연결: hello로 이름을 알린다. 원본 입력 줄의 `client`가 된다
async fn connect_named(paths: &Paths, autostart: bool) -> Result<Client> {
    let mut c = Client::connect(paths, autostart).await?;
    c.hello(porchr_proto::rpc::CLI_CLIENT).await?;
    Ok(c)
}

async fn cmd_status(paths: &Paths, json: bool) -> Result<()> {
    if json {
        return cmd_status_json(paths).await;
    }
    match Client::connect(paths, false).await {
        Ok(mut c) => {
            let h = c.hello(porchr_proto::rpc::CLI_CLIENT).await?;
            let list: Vec<SessionInfo> = c.call_as(method::SESSION_LIST, json!({})).await?;
            let running = list.iter().filter(|i| i.state.in_turn()).count();
            println!("{}", t!("cli.status.running", version = h.core_version, protocol = h.protocol, agents = h.agents.join(", ")));
            if let Some(m) = Compat::of(&h).message() {
                println!("{}", t!("cli.status.warning", message = m));
            }
            if let Some(g) = VersionGap::of(&h.core_version, env!("CARGO_PKG_VERSION")) {
                println!("{}", t!("cli.status.warning", message = g.message()));
            }
            println!("{}", t!("cli.status.sessions", n = list.len(), running = running));
            // 옛 코어는 모른다 (줄 없음)
            if let Ok(q) = c.call_as::<_, porchr_proto::rpc::OnUiQuitResult>(method::CORE_ON_UI_QUIT, json!({})).await {
                if let Some(line) = status_lifecycle_line(&q) {
                    println!("{line}");
                }
            }
        }
        Err(_) => println!("{}", t!("cli.status.off")),
    }
    println!("{}", t!("cli.status.socket", path = paths.socket.display()));
    println!("{}", t!("cli.status.state", path = paths.state.display()));
    println!("{}", t!("cli.status.index", path = paths.index_db().display()));
    Ok(())
}

/// `porchr status --json`. 글 모양(다국어화로 바뀐다)에 기대지 않고 읽게 한다. 이름은 더하기만 한다
async fn cmd_status_json(paths: &Paths) -> Result<()> {
    let mut out = json!({
        "porchr": env!("CARGO_PKG_VERSION"),
        "core": { "running": false },
        "socket": paths.socket,
        "state": paths.state,
    });
    // 붙었으면 돌고 있다. 말이 통하지 않아도(판이 다른 코어 등) running이고 까닭은 error에 (설치 스크립트가 지우기를 멈추게)
    if let Ok(mut c) = Client::connect(paths, false).await {
        out["core"] = json!({ "running": true });
        match c.hello(porchr_proto::rpc::CLI_CLIENT).await {
            Ok(h) => {
                out["core"]["version"] = json!(h.core_version);
                out["core"]["protocol"] = json!(h.protocol);
                out["core"]["agents"] = json!(h.agents);
                let list: Result<Vec<SessionInfo>> = c.call_as(method::SESSION_LIST, json!({})).await;
                match list {
                    Ok(list) => {
                        out["sessions"] = json!(list.len());
                        out["inTurn"] = json!(list.iter().filter(|i| i.state.in_turn()).count());
                    }
                    Err(e) => out["core"]["error"] = json!(format!("{e:#}")),
                }
            }
            Err(e) => out["core"]["error"] = json!(format!("{e:#}")),
        }
        // porchr-ui가 띄운 코어인가·붙은 porchr-ui 수·drain 중인가 (옛 코어는 칸 없음)
        if let Ok(q) = c.call_as::<_, porchr_proto::rpc::OnUiQuitResult>(method::CORE_ON_UI_QUIT, json!({})).await {
            out["core"]["startedByUi"] = json!(q.started_by_ui);
            out["core"]["uiClients"] = json!(q.ui_clients);
            out["core"]["draining"] = json!(q.draining);
        }
    }
    println!("{out}");
    Ok(())
}

/// `porchr status`의 수명 줄: porchr-ui가 띄운 코어면 붙은 porchr-ui 수와 마지막이 닫힐 때 할 일, drain 중이면 그것
fn status_lifecycle_line(q: &porchr_proto::rpc::OnUiQuitResult) -> Option<String> {
    use porchr_proto::rpc::UiQuitAction;
    if q.draining {
        return Some(t!("cli.status.draining", turns = q.turns, background = q.background, waiting = q.waiting).into_owned());
    }
    if !q.started_by_ui {
        return None;
    }
    let then = match q.action {
        UiQuitAction::Drain => "drain",
        UiQuitAction::Stop => "stop",
        UiQuitAction::Keep => "keep",
        UiQuitAction::Unaffected | UiQuitAction::Unknown => "?",
    };
    Some(t!("cli.status.started_by_ui", n = q.ui_clients, then = then).into_owned())
}

async fn cmd_stop(paths: &Paths) -> Result<()> {
    let Ok(mut c) = Client::connect(paths, false).await else {
        println!("{}", t!("cli.stop.already"));
        return Ok(());
    };
    c.call(method::SHUTDOWN, json!({})).await?;
    for _ in 0..200 {
        if !paths.socket.exists() {
            println!("{}", t!("cli.stop.done"));
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!("{}", t!("cli.stop.timeout"))
}

/// `porchr new --agent-session`. 이어받았으면 새 세션 id. 이미 가진 porchr 세션이 있으면 그 세션 id를 찍고 종료 코드 3,
/// porchr 밖에서 열려 있으면 어디서와 고를 것을 알리고 종료 코드 4 (둘 다 아무것도 만들지 않았다)
async fn cmd_adopt(paths: &Paths, params: AdoptParams) -> Result<()> {
    use porchr_proto::rpc::{AdoptResult, AdoptStatus};
    let mut c = Client::connect(paths, true).await?;
    let r: AdoptResult = c.call_as(method::SESSION_ADOPT, params).await?;
    match r.status {
        AdoptStatus::Adopted | AdoptStatus::Forked => {
            println!("{}", r.session_id.unwrap_or_default());
            Ok(())
        }
        AdoptStatus::Taken => {
            let session = r.session_id.unwrap_or_default();
            eprintln!("porchr: {}", t!("cli.adopt.taken", id = r.agent_session_id, session = session));
            println!("{session}");
            std::process::exit(3)
        }
        AdoptStatus::OpenElsewhere => {
            let or = |v: Option<String>| v.unwrap_or_else(|| "-".into());
            let (pid, kind, entrypoint, cwd) = match r.open {
                Some(o) => (o.pid.to_string(), or(o.kind), or(o.entrypoint), or(o.cwd)),
                None => ("-".into(), "-".into(), "-".into(), "-".into()),
            };
            eprintln!("porchr: {}", t!("cli.adopt.open", id = r.agent_session_id, pid = pid, kind = kind, entrypoint = entrypoint, cwd = cwd));
            std::process::exit(4)
        }
        AdoptStatus::Unknown => bail!("{}", t!("cli.adopt.unknown_status")),
    }
}

/// `porchr agent-sessions`: 한 세션에 두 줄 (id·고친 때·폴더·이름·가진 porchr 세션·열린 곳, 그 아래 첫 글)
async fn cmd_agent_sessions(paths: &Paths, agent: String, all: bool, json: bool) -> Result<()> {
    use porchr_proto::rpc::{AgentSessionListParams, AgentSessionListResult};
    let cwd = if all { None } else { Some(fs::canonicalize(".").context(t!("cli.agent_sessions.no_cwd"))?.to_string_lossy().into_owned()) };
    let mut c = Client::connect(paths, true).await?;
    let r: AgentSessionListResult = c.call_as(method::AGENT_SESSION_LIST, AgentSessionListParams { agent, cwd }).await?;
    if json {
        println!("{}", serde_json::to_string(&r)?);
        return Ok(());
    }
    if let Some(why) = &r.unreadable {
        eprintln!("porchr: {}", t!("cli.agent_sessions.unreadable", why = why));
    } else if r.sessions.is_empty() {
        println!("{}", t!("cli.agent_sessions.empty"));
    }
    for e in &r.sessions {
        let title = e.title.as_deref().map(|t| format!("  \"{t}\"")).unwrap_or_default();
        let owner = e.porchr_session_id.as_deref().map(|p| format!("  {}", t!("cli.agent_sessions.porchr", id = p.get(..8).unwrap_or(p)))).unwrap_or_default();
        let open = e
            .open
            .as_ref()
            .map(|o| format!("  {}", t!("cli.agent_sessions.open", pid = o.pid, kind = o.kind.as_deref().unwrap_or("-"), entrypoint = o.entrypoint.as_deref().unwrap_or("-"))))
            .unwrap_or_default();
        println!("{}  {}  {}{title}{owner}{open}", e.agent_session_id, text::local_time(e.modified_ts), e.cwd);
        if let Some(p) = &e.first_prompt {
            println!("    {p}");
        }
    }
    if r.skipped > 0 {
        println!("{}", t!("cli.agent_sessions.skipped", n = r.skipped));
    }
    Ok(())
}

/// `porchr rm`: 지우기를 모두 보내고(코어는 받으면 바로 답하고 뒤에서 지운다, porchr#25) 받은 차례로 다 지울 때까지 기다린다
/// (`sessions.removed`·`sessions.delete_failed`). 옛 코어는 다 지운 뒤에 답했다 (그때 `sessions.removed`는 답보다 먼저 와 있다)
async fn cmd_rm(paths: &Paths, sessions: Vec<String>, keep_subs: bool) -> Result<()> {
    use porchr_proto::rpc::{DeleteChildren, DeleteParams};
    let mut c = Client::connect(paths, false).await?;
    let mut failed = 0;
    let children = Some(if keep_subs { DeleteChildren::Orphan } else { DeleteChildren::With });
    // 앞에서 main과 같이 지운 sub를 또 주었으면 건너뛴다 (`porchr rm <main> <sub>`). 앞 4글자 이상이면 앞부분도
    let mut gone: Vec<String> = vec![];
    let mut accepted: Vec<DeleteResult> = vec![];
    for session in sessions {
        if gone.iter().any(|g| *g == session || (session.len() >= 4 && g.starts_with(session.as_str()))) {
            continue;
        }
        match c.call_as::<_, DeleteResult>(method::SESSION_DELETE, DeleteParams { session_id: session.clone(), children }).await {
            Ok(r) => {
                gone.push(r.session_id.clone());
                gone.extend(r.deleted_subs.iter().map(|sub| sub.session_id.clone()));
                accepted.push(r);
            }
            Err(e) => {
                eprintln!("porchr: {session}: {e:#}");
                failed += 1;
            }
        }
    }
    let mut ends = DeleteEnds::default();
    for r in accepted {
        // sub 먼저 지우므로 main이 끝났으면 같이 지운 sub의 끝도 이미 왔다
        let main = ends.wait(&mut c, &r.session_id).await?;
        if let Ok(trash) = &main {
            println!("{}", t!("cli.rm.done", session = r.session_id, trash = trash.clone().unwrap_or_else(|| r.trash_path.clone())));
        }
        for sub in &r.deleted_subs {
            // main을 못 지웠으면 그 앞에 지운 sub만
            if let Some(Ok(trash)) = ends.end(&sub.session_id).or(main.is_ok().then_some(Ok(None))) {
                println!("{}", t!("cli.rm.done_sub", session = sub.session_id, trash = trash.unwrap_or_else(|| sub.trash_path.clone())));
            }
        }
        // main으로 올린 sub는 받을 때 올렸다 (main을 못 지워도 그대로)
        for sub in &r.promoted_subs {
            println!("{}", t!("cli.rm.promoted", session = sub));
        }
        if let Err((code, message)) = main {
            eprintln!("porchr: {}: {}", r.session_id, t!("cli.rm.delete_failed", message = message, code = code));
            failed += 1;
        }
    }
    if failed > 0 {
        bail!("{}", t!("cli.rm.failed", n = failed));
    }
    Ok(())
}

/// `porchr rm`이 기다리는 동안 알림이 없으면 이만큼마다 목록으로 본다 (알림이 밀려 빠졌을 때)
const RM_CHECK_EVERY: Duration = Duration::from_secs(3);

/// 지우기의 끝: 다 지웠다(옮긴 곳, 옛 코어는 없다) / 못 지웠다(오류 코드, 까닭)
type DeleteEnd = std::result::Result<Option<String>, (i64, String)>;

/// 세션마다 지우기의 끝 (`sessions.removed`·`sessions.delete_failed`)
#[derive(Default)]
struct DeleteEnds(BTreeMap<String, DeleteEnd>);

impl DeleteEnds {
    fn end(&self, id: &str) -> Option<DeleteEnd> {
        self.0.get(id).cloned()
    }

    /// 알림 하나를 읽는다. 목록을 바로 다시 봐야 하면(이 연결이 알림을 받지 못했다: `changes.missed`, 그 사이 끝이 빠졌을 수 있다) true
    fn note(&mut self, n: porchr_proto::rpc::Notification) -> bool {
        use porchr_proto::rpc::{notify, SessionDeleteFailed, SessionRemoved};
        match n.method.as_str() {
            notify::CHANGES_MISSED => return true,
            notify::SESSIONS_REMOVED => {
                if let Ok(r) = serde_json::from_value::<SessionRemoved>(n.params) {
                    self.0.insert(r.session_id, Ok(r.trash_path));
                }
            }
            notify::SESSIONS_DELETE_FAILED => {
                if let Ok(f) = serde_json::from_value::<SessionDeleteFailed>(n.params) {
                    self.0.insert(f.session_id, Err((f.code, f.message)));
                }
            }
            _ => {}
        }
        false
    }

    /// 이 세션의 끝을 기다린다. 알림이 한동안 없거나 이 연결이 알림을 받지 못했으면(`changes.missed`) 목록을 본다: 없으면 다 지웠고, 있는데
    /// 지우는 중이 아니면 못 지웠다
    async fn wait(&mut self, c: &mut Client, id: &str) -> Result<DeleteEnd> {
        loop {
            if let Some(end) = self.end(id) {
                return Ok(end);
            }
            let look = match tokio::time::timeout(RM_CHECK_EVERY, c.next_notification()).await {
                Ok(Ok(Some(n))) => self.note(n),
                Ok(Ok(None)) => bail!("{}", t!("cli.rm.core_gone", session = id)),
                Ok(Err(e)) => return Err(e),
                Err(_) => true,
            };
            if !look {
                continue;
            }
            let list: Vec<SessionInfo> = c.call_as(method::SESSION_LIST, json!({})).await?;
            // 목록을 묻는 사이 온 알림이 먼저다 (옮긴 곳·까닭이 있다)
            while let Ok(Ok(Some(n))) = tokio::time::timeout(Duration::ZERO, c.next_notification()).await {
                self.note(n);
            }
            if self.end(id).is_some() {
                continue;
            }
            match list.iter().find(|i| i.session_id == id) {
                None => {
                    self.0.insert(id.to_string(), Ok(None));
                }
                Some(i) if !i.deleting => {
                    self.0.insert(id.to_string(), Err((porchr_proto::rpc::code::INTERNAL, t!("cli.rm.not_deleted").into_owned())));
                }
                Some(_) => {}
            }
        }
    }
}

/// `porchr trash`: 지운 때 최근 것부터 한 줄씩 (항목 이름, 지운 때, 크기, 폴더, 이름, sub였으면 부모), 끝에 전체
async fn cmd_trash_list(paths: &Paths, json_out: bool) -> Result<()> {
    let mut c = Client::connect(paths, true).await?;
    let r: porchr_proto::rpc::TrashListResult = c.call_as(method::TRASH_LIST, json!({})).await?;
    if json_out {
        println!("{}", serde_json::to_string(&r)?);
        return Ok(());
    }
    let place = paths.trash_dir();
    if r.entries.is_empty() {
        println!("{}", t!("cli.trash.empty_list", path = place.display()));
        return Ok(());
    }
    for e in &r.entries {
        let when = e.deleted_ts.map(text::local_time).unwrap_or_else(|| "??-?? ??:??".into());
        let title = e.title.as_deref().map(|t| format!("  \"{t}\"")).unwrap_or_default();
        let parent = e.parent_session_id.as_deref().map(|p| format!(" {}", t!("cli.ls.parent", id = p.get(..8).unwrap_or(p)))).unwrap_or_default();
        println!("{}  {when}  {:>8}  {}{parent}{title}", e.entry, text::human_bytes(e.bytes), e.cwd.as_deref().unwrap_or("?"));
    }
    println!("{}", t!("cli.trash.total", n = r.entries.len(), size = text::human_bytes(r.total_bytes), path = place.display()));
    Ok(())
}

async fn cmd_trash_restore(paths: &Paths, entry: String) -> Result<()> {
    let mut c = connect_named(paths, true).await?;
    let r: porchr_proto::rpc::TrashRestoreResult = c.call_as(method::TRASH_RESTORE, porchr_proto::rpc::TrashRef { entry }).await?;
    match &r.promoted_from {
        Some(p) => println!("{}", t!("cli.trash.restored_promoted", id = r.session_id, parent = p.get(..8).unwrap_or(p))),
        None => println!("{}", t!("cli.trash.restored", id = r.session_id)),
    }
    Ok(())
}

async fn cmd_trash_empty(paths: &Paths, entry: Option<String>, all: bool) -> Result<()> {
    let mut c = connect_named(paths, true).await?;
    let r: porchr_proto::rpc::TrashEmptyResult = c.call_as(method::TRASH_EMPTY, porchr_proto::rpc::TrashEmptyParams { entry, all }).await?;
    println!("{}", t!("cli.trash.emptied", n = r.removed.len(), size = text::human_bytes(r.bytes)));
    for f in &r.failed {
        eprintln!("porchr: {}", t!("cli.trash.empty_failed", entry = f.entry, error = f.message));
    }
    if !r.failed.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

async fn cmd_ls(paths: &Paths) -> Result<()> {
    let mut c = Client::connect(paths, true).await?;
    let list: Vec<SessionInfo> = c.call_as(method::SESSION_LIST, json!({})).await?;
    if list.is_empty() {
        println!("{}", t!("cli.ls.empty"));
    }
    // 옛 코어는 폴더 차례를 모른다: 모두 이름순
    let folders = c.call_as::<_, FolderOrder>(method::FOLDER_ORDER, json!({})).await.map(|o| o.folders).unwrap_or_default();
    for i in tree_order(list, &folders) {
        // 세션 안에서 바꿨으면 지금 모드 (옛 코어는 모른다)
        let mode = match i.agent_permission_mode.as_deref().or(i.permission_mode.as_deref()) {
            Some(m) => text::mode_name(m).to_string(),
            // 세션 옵션이 없으면 claude를 처음 띄울 때 정한다
            None if !i.started => t!("cli.ls.mode_at_launch").into_owned(),
            None => t!("cli.ls.mode_cli").into_owned(),
        };
        let pending = ls_marks(&i);
        let title = i.title.as_deref().map(|t| format!("  \"{t}\"")).unwrap_or_default();
        let parent = i.parent_session_id.as_deref().map(|p| format!(" {}", t!("cli.ls.parent", id = p.get(..8).unwrap_or(p)))).unwrap_or_default();
        let flow = match (i.flow_step, i.flow_step_name.as_deref()) {
            (Some(n), Some(name)) => format!(" {}", t!("cli.ls.flow_step", n = n, name = name)),
            _ => String::new(),
        };
        let mode_label = t!("cli.ls.mode");
        println!("{}  {:<19} {:<6} {mode_label}={:<17} seq={:<5} {}{}{}{}{}", i.session_id, i.state.name(), i.agent, mode, i.last_seq, i.cwd, parent, flow, pending, title);
    }
    Ok(())
}

/// `porchr ls` 줄 끝의 표시: 기다리는 권한·질문, 우편함, 지우는 중 (앞에 한 칸씩)
fn ls_marks(i: &SessionInfo) -> String {
    let mut marks = String::new();
    if !i.pending_permissions.is_empty() {
        marks.push_str(&format!(" {}", t!("cli.ls.pending_permissions", n = i.pending_permissions.len())));
    }
    if !i.pending_elicitations.is_empty() {
        marks.push_str(&format!(" {}", t!("cli.ls.pending_questions", n = i.pending_elicitations.len())));
    }
    if i.queued_messages > 0 {
        marks.push_str(&format!(" {}", t!("cli.ls.queued", n = i.queued_messages)));
    }
    // 지우는 중 (porchr#25): 다 지우면 목록에서 빠진다
    if i.deleting {
        marks.push_str(&format!(" {}", t!("cli.ls.deleting")));
    }
    marks
}

/// 목록 차례: 세션 트리와 같다 (모든 UI가 같은 차례). 폴더(main의 `cwd`)는 폴더 차례(`folder.order`)에 적힌 것이 그 차례로, 나머지는 그 뒤에
/// 이름순. 폴더 안의 main과 main 안의 sub는 순서 값이 큰 것이 위 (같으면 세션 id가 큰 것이, 옛 코어는 순서 값 대신 만든 시각) 그 sub는
/// main 바로 뒤. 목록에 없는 부모를 가리키는 sub는 main처럼
fn tree_order(list: Vec<SessionInfo>, folders: &[String]) -> Vec<SessionInfo> {
    let ids: std::collections::HashSet<String> = list.iter().map(|i| i.session_id.clone()).collect();
    let parent_of = |i: &SessionInfo| i.parent_session_id.clone().filter(|p| ids.contains(p));
    let (mut subs, mut mains): (Vec<SessionInfo>, Vec<SessionInfo>) = list.into_iter().partition(|i| parent_of(i).is_some());
    let key = |i: &SessionInfo| (i.order.unwrap_or(i.created_ts), i.session_id.clone());
    mains.sort_by_key(|i| std::cmp::Reverse(key(i)));
    subs.sort_by_key(|i| std::cmp::Reverse(key(i)));
    // 폴더 차례로 (안정 정렬이라 폴더 안의 차례는 그대로)
    let rank = |cwd: &str| folders.iter().position(|f| f == cwd).unwrap_or(usize::MAX);
    mains.sort_by(|a, b| rank(&a.cwd).cmp(&rank(&b.cwd)).then_with(|| a.cwd.cmp(&b.cwd)));
    let mut out = Vec::with_capacity(mains.len() + subs.len());
    for m in mains {
        let id = m.session_id.clone();
        out.push(m);
        out.extend(subs.iter().filter(|s| parent_of(s).as_deref() == Some(id.as_str())).cloned());
    }
    out
}

/// 세션 목록에서 전체 id나 겹치지 않는 앞부분(4글자 이상)으로 찾는다 (코어의 세션 찾기와 같은 규칙)
fn find_session(list: Vec<SessionInfo>, key: &str) -> Result<SessionInfo> {
    if let Some(i) = list.iter().position(|i| i.session_id == key) {
        return Ok(list.into_iter().nth(i).expect("방금 찾았다"));
    }
    if key.chars().count() < 4 {
        bail!("{}", t!("cli.session_not_found_short", key = key));
    }
    let mut found: Vec<SessionInfo> = list.into_iter().filter(|i| i.session_id.starts_with(key)).collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => bail!("{}", t!("cli.session_not_found", key = key)),
        _ => bail!("{}", t!("cli.session_ambiguous", key = key)),
    }
}

/// `porchr spec`: 바꿀 칸이 없으면 세션 목록의 spec과 권한 모드를 보이고, 있으면 `session.spec.set` 결과
async fn cmd_spec(paths: &Paths, session: String, mut p: SpecSetParams, json_out: bool) -> Result<()> {
    let mut c = connect_named(paths, true).await?;
    if p.model.is_none() && p.effort.is_none() && p.permission_mode.is_none() {
        let list: Vec<SessionInfo> = c.call_as(method::SESSION_LIST, json!({})).await?;
        let i = find_session(list, &session)?;
        if json_out {
            let mut out = serde_json::Map::new();
            out.insert("spec".into(), serde_json::to_value(i.spec.clone().unwrap_or_default())?);
            if let Some(m) = &i.permission_mode {
                out.insert("permissionMode".into(), json!(m));
            }
            if let Some(m) = &i.agent_permission_mode {
                out.insert("agentPermissionMode".into(), json!(m));
            }
            if let Some(m) = &i.launch_permission_mode {
                out.insert("launchPermissionMode".into(), serde_json::to_value(m)?);
            }
            println!("{}", serde_json::Value::Object(out));
        } else {
            println!("{}", text::spec_show(&i));
        }
        return Ok(());
    }
    p.session_id = session;
    let r: SpecSetResult = c.call_as(method::SESSION_SPEC_SET, p).await?;
    if json_out {
        println!("{}", serde_json::to_string(&r)?);
    } else {
        for line in text::spec_set_lines(&r) {
            println!("{line}");
        }
    }
    // 일부만 됐다: 못 한 칸은 표준 에러에, 종료 코드는 실패 (된 칸은 위에 나왔다)
    if !r.failed.is_empty() {
        let list = r.failed.iter().map(|f| t!("cli.spec.failed_field", field = f.field, error = f.error).into_owned()).collect::<Vec<_>>().join("; ");
        anyhow::bail!(t!("cli.spec.partly_failed", list = list).into_owned());
    }
    Ok(())
}

/// `porchr mode`: 모드가 없으면 다음 모드(`session.permission_mode.set`), 있으면 spec 창과 같은 길(`session.spec.set`의 권한 모드 칸).
/// 출력은 바뀐 모드 (사람이 보는 이름: Claude `default`는 manual), CLI가 거절해 건너뛴 모드는 표준 에러에
async fn cmd_mode(paths: &Paths, session: String, mode: Option<String>, json_out: bool) -> Result<()> {
    let mut c = connect_named(paths, true).await?;
    let r: PermissionModeSetResult = match mode {
        Some(mode) => {
            let r: SpecSetResult = c.call_as(method::SESSION_SPEC_SET, SpecSetParams { session_id: session, permission_mode: Some(mode), ..Default::default() }).await?;
            r.permission_mode.context("session.spec.set: no permissionMode in the answer")?
        }
        None => c.call_as(method::SESSION_PERMISSION_MODE_SET, PermissionModeSetParams { session_id: session, mode: None }).await?,
    };
    if json_out {
        println!("{}", serde_json::to_string(&r)?);
        return Ok(());
    }
    for s in &r.skipped {
        eprintln!("{}", t!("cli.mode.skipped", mode = s.mode, error = s.error));
    }
    println!("{}", text::mode_name(&r.mode));
    Ok(())
}

/// `porchr setup`: 인자가 있으면 묻지 않고 남기고, 남긴 답을 보인다 (둘 다 주면 권한 모드 → 조작 플러그인 차례로 남긴다). 인자가 없으면
/// 두 답을 보이고 권한 모드를 묻는다. 조작 플러그인은 묻지 않는다: 어떤 것이 깔렸는지는 porchr-ui가 안다 (그 처음 실행 창에서 고른다)
async fn cmd_setup(paths: &Paths, agent: String, choice: Option<String>, keymap: Option<String>) -> Result<()> {
    use porchr_proto::{SetupKeymapParams, SetupResult, SetupSetParams};
    let mut c = Client::connect(paths, true).await?;
    if choice.is_some() || keymap.is_some() {
        let (set_mode, set_keymap) = (choice.is_some(), keymap.is_some());
        let mut r: Option<SetupResult> = None;
        if let Some(choice) = choice {
            r = Some(c.call_as(method::SETUP_SET, SetupSetParams { agent: agent.clone(), choice }).await?);
        }
        if let Some(keymap) = keymap {
            r = Some(c.call_as(method::SETUP_KEYMAP_SET, SetupKeymapParams { keymap }).await?);
        }
        let r = r.expect("인자가 하나는 있다");
        let mut parts = vec![];
        if set_keymap {
            parts.push(text::keymap_text(&r));
        }
        if set_mode {
            let a = r.agent(&agent).with_context(|| t!("cli.setup.agent_unknown_to_core"))?;
            parts.push(text::setup_text(a));
        }
        print!("{}", parts.join("\n"));
        return Ok(());
    }
    let r: SetupResult = c.call_as(method::SETUP_GET, json!({})).await?;
    let a = r.agent(&agent).with_context(|| t!("cli.setup.unknown_agent", agent = agent))?;
    print!("{}\n{}", text::keymap_text(&r), text::setup_text(a));
    print!("\n{} ", t!("cli.setup.ask"));
    std::io::Write::flush(&mut std::io::stdout())?;
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line)? == 0 || line.trim().is_empty() {
        println!("\n{}", t!("cli.setup.kept"));
        return Ok(());
    }
    let n: usize = line.trim().parse().ok().filter(|n| (1..=a.choices.len()).contains(n)).with_context(|| t!("cli.setup.bad_number", max = a.choices.len(), input = line.trim()))?;
    let choice = a.choices[n - 1].choice.clone();
    let _: SetupResult = c.call_as(method::SETUP_SET, SetupSetParams { agent, choice: choice.clone() }).await?;
    println!("{}", t!("cli.setup.saved", choice = choice));
    Ok(())
}

/// `porchr prompt --image`: 파일마다 그림 하나. 형식은 바이트 머리로 보고(코어가 받는 형식만), 바이트 그대로 base64로, 이름은 차례대로
/// `Image #k`. 코어에 보내기 전에 읽는다 (못 읽거나 그림이 아니면 질문을 보내지 않는다)
fn read_prompt_images(files: &[PathBuf]) -> Result<Vec<porchr_proto::rpc::PromptImage>> {
    use base64::Engine;
    let max = porchr_proto::rpc::PROMPT_IMAGE_MAX_BYTES;
    let mut images = vec![];
    for (i, f) in files.iter().enumerate() {
        let read_failed = || t!("cli.prompt.image_read_failed", path = f.display()).into_owned();
        if fs::metadata(f).with_context(read_failed)?.len() > max as u64 {
            bail!("{}", t!("cli.prompt.image_too_big", path = f.display(), max = max / (1024 * 1024)));
        }
        let bytes = fs::read(f).with_context(read_failed)?;
        let Some(mime) = porchr_core::images::sniff(&bytes) else {
            bail!("{}", t!("cli.prompt.image_unknown_type", path = f.display(), types = porchr_proto::rpc::PROMPT_IMAGE_TYPES.join(", ")));
        };
        images.push(porchr_proto::rpc::PromptImage {
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
            mime_type: mime.into(),
            name: Some(format!("Image #{}", i + 1)),
        });
    }
    Ok(images)
}

async fn cmd_prompt(paths: &Paths, session: String, text: String, image_files: &[PathBuf], wait: bool, json_out: bool) -> Result<()> {
    let images = read_prompt_images(image_files)?;
    let mut c = connect_named(paths, true).await?;
    let mut sid = session;
    if wait {
        // 질문을 보내기 전에 "지금부터" 구독해야 첫 이벤트를 놓치지 않는다
        let r: SubscribeResult =
            c.call_as(method::EVENTS_SUBSCRIBE, SubscribeParams { session_id: sid.clone(), after_seq: None }).await?;
        sid = r.session_id;
    }
    let r: PromptResult = c.call_as(method::SESSION_PROMPT, PromptParams { session_id: sid.clone(), text, images }).await?;
    if !wait {
        println!("turn {}", r.turn_id);
        return Ok(());
    }
    // 터미널이면 권한 요청을 이 자리에서 묻는다. 아니면 다른 터미널에서 `porchr allow/deny`로 답한다
    let interactive = !json_out && std::io::stdin().is_terminal();
    let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<String>(4);
    if interactive {
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if line_tx.blocking_send(line).is_err() {
                    break;
                }
            }
        });
    }
    enum Next {
        Note(Option<porchr_proto::rpc::Notification>),
        Line(String),
    }
    let mut printer = text::Printer::default();
    let mut asking: Option<String> = None;
    loop {
        let next = tokio::select! {
            n = c.next_notification() => Next::Note(n?),
            Some(line) = line_rx.recv(), if asking.is_some() => Next::Line(line),
        };
        match next {
            Next::Note(None) => break,
            Next::Note(Some(n)) => {
                if n.method != notify::EVENT {
                    continue;
                }
                let Some(ev) = typed_event(n.params) else { continue };
                if ev.session_id != sid {
                    continue;
                }
                if json_out {
                    println!("{}", serde_json::to_string(&ev)?);
                } else {
                    printer.print(&ev);
                }
                match &ev.body {
                    EventBody::PermissionRequest(p) if asking.is_none() => {
                        let request_id = &p.request_id;
                        if interactive {
                            text::ask(&format!("{} ", t!("cli.prompt.ask_permission")));
                            asking = Some(request_id.clone());
                        } else if !json_out {
                            println!("  {}", t!("cli.prompt.permission_hint", id = &sid[..8]));
                        }
                    }
                    EventBody::ElicitationRequest(_) if !json_out => {
                        println!("  {}", t!("cli.prompt.answer_hint", id = &sid[..8]));
                    }
                    EventBody::PermissionResolved(p) if asking.as_deref() == Some(p.request_id.as_str()) => {
                        asking = None;
                    }
                    EventBody::TurnEnded(_) => break,
                    EventBody::SessionState(p) if p.state == Some(SessionState::Exited) => break,
                    _ => {}
                }
            }
            Next::Line(line) => {
                let Some(rid) = asking.take() else { continue };
                // 한글 입력 상태에서 y는 ㅛ로 들어온다
                let allow = matches!(line.trim(), "y" | "Y" | "yes" | "ㅛ");
                let params = PermissionRespondParams {
                    session_id: sid.clone(),
                    request_id: Some(rid),
                    option_id: None,
                    decision: Some(if allow { Decision::Allow } else { Decision::Deny }),
                    message: None,
                    by: Some("porchr-cli".into()),
                };
                if let Err(e) = c.call(method::SESSION_PERMISSION_RESPOND, params).await {
                    println!("  {}", t!("cli.prompt.respond_failed", error = format!("{e:#}")));
                }
            }
        }
    }
    printer.finish();
    Ok(())
}

/// `porchr send`: 보낸 이는 사용자(이 CLI), `--from`이면 그 세션의 에이전트 (porchr가 틀을 붙여 전한다)
async fn cmd_send(paths: &Paths, session: String, text: String, from: Option<String>) -> Result<()> {
    use porchr_proto::rpc::{MessageSendParams, MessageSendResult, MessageStatus};
    let mut c = connect_named(paths, true).await?;
    let r: MessageSendResult = c.call_as(method::SESSION_MESSAGE_SEND, MessageSendParams { session_id: session, text, from_session_id: from, launch_id: None }).await?;
    let short = r.session_id.get(..8).unwrap_or(&r.session_id);
    println!(
        "{}",
        match r.status {
            MessageStatus::Delivered => t!("cli.send.delivered", id = short),
            MessageStatus::Queued => t!("cli.send.queued", id = short, n = r.ahead),
            MessageStatus::Held => t!("cli.send.held", id = short),
            MessageStatus::Unknown => t!("cli.send.sent", id = short),
        }
    );
    Ok(())
}

// ── 흐름 ────────────────────────────────────

#[allow(clippy::too_many_arguments)]
async fn cmd_handoff(paths: &Paths, session: String, report: Vec<String>, file: Option<PathBuf>, last: bool, next: Option<String>, step: Option<String>, next_agent: Option<String>, agent: bool, leave_background_tasks: bool) -> Result<()> {
    use porchr_proto::rpc::{FlowHandoffParams, FlowHandoffResult, FlowWaitParams, HandoffStatus, SessionResult};
    let mut c = connect_named(paths, true).await?;
    let report = match (file, last) {
        (Some(f), _) => fs::read_to_string(&f).with_context(|| t!("cli.handoff.file_failed", path = f.display()).into_owned())?,
        (None, true) => {
            let r: SessionResult = c.call_as(method::SESSION_RESULT, SessionRef { session_id: session.clone() }).await?;
            last_report(r.last_turn)?
        }
        (None, false) => report.join(" "),
    };
    if report.trim().is_empty() {
        bail!("{}", t!("cli.handoff.no_report"));
    }
    let params = FlowHandoffParams { session_id: session.clone(), report, next_step: next, step, next_agent, next_model: None, next_effort: None, agent, leave_background_tasks, launch_id: None };
    let mut r: FlowHandoffResult = c.call_as(method::FLOW_HANDOFF, params).await?;
    if r.status == HandoffStatus::Awaiting {
        eprintln!("{}", t!("cli.handoff.awaiting"));
    }
    while r.status == HandoffStatus::Awaiting {
        r = c.call_as(method::FLOW_WAIT, FlowWaitParams { session_id: session.clone(), handoff_id: r.handoff_id.clone(), timeout_ms: Some(20_000), launch_id: None }).await?;
    }
    let next = format!("{} \"{}\"", r.next.index, r.next.name);
    match r.status {
        HandoffStatus::Done => println!("{}", t!("cli.handoff.done", next = next, id = r.next_session_id.as_deref().map(short_id).unwrap_or("?"), report = r.report_path)),
        HandoffStatus::Approved => println!("{}", t!("cli.handoff.approved", next = next, report = r.report_path)),
        HandoffStatus::Rejected => bail!("{}", t!("cli.handoff.rejected", message = r.message.as_deref().unwrap_or("-"))),
        _ => bail!("{}", t!("cli.handoff.withdrawn")),
    }
    Ok(())
}

/// `porchr handoff --last`의 보고: 마지막으로 끝난 턴의 에이전트 글. 끝난 턴이 없는 것과 끝난 턴에 글이 없는 것(사용자가 멈춘 턴 등)은 까닭을 갈라 알린다
fn last_report(last: Option<porchr_proto::rpc::TurnResult>) -> Result<String> {
    let Some(turn) = last else { bail!("{}", t!("cli.handoff.no_turn")) };
    match turn.text.filter(|t| !t.trim().is_empty()) {
        Some(text) => Ok(text),
        None => bail!("{}", t!("cli.handoff.no_text", reason = turn.stop_reason)),
    }
}

fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// 넘김 상태 글 (흐름 목록·보기)
fn handoff_state(h: &porchr_proto::FlowHandoffInfo) -> String {
    use porchr_proto::{HandoffBy, HandoffState};
    let mut s = match h.state {
        HandoffState::Awaiting => t!("cli.flow.awaiting", next = h.next_step),
        HandoffState::Approved => t!("cli.flow.approved", next = h.next_step),
        HandoffState::Done => t!("cli.flow.done", next = h.next_step),
        HandoffState::Unknown => t!("cli.flow.unknown"),
    }
    .into_owned();
    if h.by == HandoffBy::User {
        s.push_str(&format!(" · {}", t!("cli.flow.by_user")));
    }
    if h.edited {
        s.push_str(&format!(" · {}", t!("cli.flow.edited")));
    }
    s
}

async fn cmd_usage(paths: &Paths, json: bool) -> Result<()> {
    use porchr_proto::rpc::UsageResult;
    let mut c = Client::connect(paths, true).await?;
    // 떠 있는 claude에 물은 새 값을 기다렸다가 (한 번 찍고 끝나서. 옛 코어는 인자를 보지 않는다)
    let r: UsageResult = c.call_as(method::USAGE_GET, porchr_proto::rpc::UsageGetParams { wait: true }).await.map_err(usage_error)?;
    if json {
        println!("{}", serde_json::to_string(&r)?);
    } else {
        print!("{}", text::usage_text(&r, porchr_core::now_ms()));
    }
    Ok(())
}

/// `usage.get`의 오류: 그 메서드를 모르는 옛 코어면 날것 오류 대신 코어를 다시 띄우라고. 다른 오류는 그대로
fn usage_error(e: anyhow::Error) -> anyhow::Error {
    if e.to_string().ends_with(&format!(" {})", porchr_proto::rpc::code::METHOD_NOT_FOUND)) {
        return anyhow::anyhow!("{}", t!("cli.usage.old_core"));
    }
    e
}

async fn cmd_flow_ls(paths: &Paths, json: bool) -> Result<()> {
    use porchr_proto::rpc::FlowListResult;
    let mut c = Client::connect(paths, true).await?;
    let r: FlowListResult = c.call_as(method::FLOW_LIST, json!({})).await?;
    if json {
        for f in &r.flows {
            println!("{}", serde_json::to_string(f)?);
        }
        return Ok(());
    }
    if r.flows.is_empty() {
        println!("{}", t!("cli.flow.empty"));
        return Ok(());
    }
    let list: Vec<SessionInfo> = c.call_as(method::SESSION_LIST, json!({})).await?;
    let state = |id: &str| list.iter().find(|i| i.session_id == id).map(|i| i.state.name().to_string()).unwrap_or_else(|| t!("cli.flow.gone").into_owned());
    for f in &r.flows {
        let ended = f.ended_ts.map(|_| format!("  {}", t!("cli.flow.ended"))).unwrap_or_default();
        println!("{}  {}  {}{ended}", f.flow_id, f.cwd, t!("cli.flow.steps", n = f.steps.len()));
        for st in &f.steps {
            let handoff = st.handoff.as_ref().map(|h| format!("  {}", handoff_state(h))).unwrap_or_default();
            println!("  {}. {}  {} ({}){handoff}", st.index, st.name, short_id(&st.session_id), state(&st.session_id));
        }
    }
    Ok(())
}

/// `porchr flow end`: 흐름 id로 찾고, 없으면 그 단계 세션으로
async fn cmd_flow_end(paths: &Paths, key: String, reopen: bool) -> Result<()> {
    use porchr_proto::rpc::{code, FlowEndParams};
    let mut c = Client::connect(paths, true).await?;
    let by_flow = FlowEndParams { flow_id: Some(key.clone()), reopen, ..Default::default() };
    let f: porchr_proto::FlowInfo = match c.call_as(method::FLOW_END, by_flow).await {
        Ok(f) => f,
        Err(e) if e.to_string().ends_with(&format!(" {})", code::FLOW_NOT_FOUND)) => {
            c.call_as(method::FLOW_END, FlowEndParams { session_id: Some(key.clone()), reopen, ..Default::default() }).await.map_err(|e2| match e2.to_string().contains(&format!(" {})", code::SESSION_NOT_FOUND)) {
                true => anyhow::anyhow!("{}", t!("cli.flow.not_in_flow", key = key)),
                false => e2,
            })?
        }
        Err(e) => return Err(e),
    };
    match f.ended_ts {
        Some(_) => println!("{}", t!("cli.flow.ended_done", id = f.flow_id)),
        None => println!("{}", t!("cli.flow.reopened", id = f.flow_id)),
    }
    Ok(())
}

async fn cmd_flow_show(paths: &Paths, key: String, json: bool) -> Result<()> {
    use porchr_proto::rpc::{code, FlowGetParams, FlowGetResult};
    let mut c = Client::connect(paths, true).await?;
    // 흐름 id로 찾고, 없으면 그 단계 세션으로
    let r: FlowGetResult = match c.call_as(method::FLOW_GET, FlowGetParams { flow_id: Some(key.clone()), ..Default::default() }).await {
        Ok(r) => r,
        Err(e) if e.to_string().ends_with(&format!(" {})", code::FLOW_NOT_FOUND)) => c.call_as(method::FLOW_GET, FlowGetParams { session_id: Some(key.clone()), ..Default::default() }).await?,
        Err(e) => return Err(e),
    };
    let f = r.flow.with_context(|| t!("cli.flow.not_in_flow", key = key))?;
    if json {
        println!("{}", serde_json::to_string(&f)?);
        return Ok(());
    }
    let list: Vec<SessionInfo> = c.call_as(method::SESSION_LIST, json!({})).await?;
    println!("{}", t!("cli.flow.head", id = f.flow_id, cwd = f.cwd));
    println!("{}", t!("cli.flow.path", path = f.path));
    if f.ended_ts.is_some() {
        println!("{}", t!("cli.flow.ended_head"));
    }
    for st in &f.steps {
        let state = list.iter().find(|i| i.session_id == st.session_id).map(|i| i.state.name().to_string()).unwrap_or_else(|| t!("cli.flow.gone").into_owned());
        println!("{}. {}  {} ({state})", st.index, st.name, st.session_id);
        if let Some(p) = &st.report_path {
            println!("   {}", t!("cli.flow.report", path = p));
        }
        if let Some(h) = &st.handoff {
            println!("   {}", handoff_state(h));
        }
    }
    Ok(())
}

async fn cmd_respond(
    paths: &Paths,
    session: String,
    request: Option<String>,
    decision: Decision,
    option_id: Option<String>,
    message: Option<String>,
) -> Result<()> {
    let mut c = connect_named(paths, false).await?;
    let params = PermissionRespondParams {
        session_id: session,
        request_id: request,
        option_id,
        decision: Some(decision),
        message,
        by: Some("porchr-cli".into()),
    };
    let r: PermissionRespondResult = c.call_as(method::SESSION_PERMISSION_RESPOND, params).await?;
    println!("{}", t!("cli.respond.done", decision = decision.name(), request = r.request_id));
    Ok(())
}

/// 질문에 답한다. 질문의 양식(속성 순서와 종류)은 세션 기록에서 찾는다
async fn cmd_answer(paths: &Paths, session: String, answers: Vec<String>, request: Option<String>, decline: bool) -> Result<()> {
    let mut c = connect_named(paths, false).await?;
    let content = if decline {
        None
    } else {
        let req = find_elicitation(&mut c, &session, request.as_deref()).await?;
        let props: Vec<(&String, &ElicitationProperty)> = req.requested_schema.properties.iter().collect();
        if answers.len() > props.len() {
            bail!("{}", t!("cli.answer.too_many", questions = props.len(), answers = answers.len()));
        }
        let mut content = BTreeMap::new();
        for ((key, prop), answer) in props.iter().zip(&answers) {
            if answer == "-" {
                continue;
            }
            let value = match prop {
                ElicitationProperty::Array(_) => {
                    ElicitationValue::StringArray(answer.split(',').map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect())
                }
                ElicitationProperty::Number(_) => ElicitationValue::Number(answer.trim().parse().with_context(|| t!("cli.answer.not_number", key = key, answer = answer))?),
                _ => ElicitationValue::String(answer.clone()),
            };
            content.insert((*key).clone(), value);
        }
        Some(content)
    };
    let action = if decline { ElicitationAction::Decline } else { ElicitationAction::Accept };
    let params = ElicitationRespondParams { session_id: session, request_id: request, action, content, by: Some("porchr-cli".into()) };
    let r: ElicitationRespondResult = c.call_as(method::SESSION_ELICITATION_RESPOND, params).await?;
    println!("{}", t!("cli.respond.done", decision = action.name(), request = r.request_id));
    Ok(())
}

/// 세션 기록에서 아직 답하지 않은 질문을 찾는다 (`request`가 있으면 그것)
async fn find_elicitation(c: &mut Client, session: &str, request: Option<&str>) -> Result<ElicitationRequest> {
    let r: SubscribeResult = c.call_as(method::EVENTS_SUBSCRIBE, SubscribeParams { session_id: session.into(), after_seq: Some(0) }).await?;
    let mut open: Vec<ElicitationRequest> = vec![];
    loop {
        if r.last_seq == 0 {
            break;
        }
        let Some(n) = c.next_notification().await? else { break };
        if n.method != notify::EVENT {
            continue;
        }
        let Ok(raw) = serde_json::from_value::<RawEvent>(n.params) else { continue };
        match raw.typed().map(|e| e.body) {
            Some(EventBody::ElicitationRequest(q)) => open.push(q),
            Some(EventBody::ElicitationResolved(x)) => open.retain(|q| q.request_id != x.request_id),
            _ => {}
        }
        if raw.seq >= r.last_seq {
            break;
        }
    }
    let _ = c.call(method::EVENTS_UNSUBSCRIBE, SessionRef { session_id: r.session_id }).await;
    match request {
        Some(id) => open.into_iter().find(|q| q.request_id == id).with_context(|| t!("cli.answer.not_pending", id = id)),
        None if open.len() == 1 => Ok(open.remove(0)),
        None if open.is_empty() => bail!("{}", t!("cli.answer.none_pending")),
        None => bail!("{}", t!("cli.answer.many_pending", ids = open.iter().map(|q| q.request_id.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

async fn cmd_events(paths: &Paths, session: String, after: u64, follow: bool, text_out: bool) -> Result<()> {
    // 이름을 댄다: 코어는 porchr CLI의 구독으로는 구독 사용량을 새로 고치지 않는다
    let mut c = connect_named(paths, true).await?;
    let r: SubscribeResult =
        c.call_as(method::EVENTS_SUBSCRIBE, SubscribeParams { session_id: session, after_seq: Some(after) }).await?;
    if !follow && r.last_seq <= after {
        return Ok(());
    }
    let mut printer = text::Printer::default();
    while let Some(n) = c.next_notification().await? {
        if n.method != notify::EVENT {
            continue;
        }
        let raw: RawEvent = serde_json::from_value(n.params)?;
        if raw.session_id != r.session_id {
            continue;
        }
        let done = !follow && raw.seq >= r.last_seq;
        let Some(ev) = raw.typed() else {
            // 이 CLI가 모르는 종류(더 새 코어): JSON 줄은 그대로 내고, 글로는 건너뛴다
            if !text_out {
                println!("{}", serde_json::to_string(&raw)?);
            }
            if done {
                break;
            }
            continue;
        };
        if text_out {
            printer.print(&ev);
        } else {
            println!("{}", serde_json::to_string(&ev)?);
        }
        if done {
            break;
        }
    }
    printer.finish();
    Ok(())
}

/// 알림의 이벤트를 푼다. 모르는 종류(더 새 코어)는 None
fn typed_event(params: serde_json::Value) -> Option<Event> {
    serde_json::from_value::<RawEvent>(params).ok()?.typed()
}

#[allow(clippy::too_many_arguments)]
async fn cmd_search(
    paths: &Paths,
    words: Vec<String>,
    here: bool,
    cwd: Option<PathBuf>,
    session: Option<String>,
    kind: Vec<String>,
    limit: Option<usize>,
    json_out: bool,
) -> Result<()> {
    let folder = match (here, cwd) {
        (true, _) => Some(std::env::current_dir()?),
        (false, Some(c)) => Some(c),
        (false, None) => None,
    };
    let cwd = match folder {
        Some(f) => Some(fs::canonicalize(&f).with_context(|| t!("cli.no_folder", path = f.display()))?.to_string_lossy().into_owned()),
        None => None,
    };
    let mut kinds = Vec::new();
    for k in kind.iter().map(|k| k.trim()).filter(|k| !k.is_empty()) {
        match SearchKind::parse(k) {
            Some(k) => kinds.push(k),
            None => bail!("{}", t!("cli.search.unknown_kind", kind = k, kinds = SearchKind::ALL.map(|k| k.name()).join(", "))),
        }
    }
    let mut c = Client::connect(paths, true).await?;
    let r: SearchResult = c.call_as(method::SEARCH_QUERY, SearchParams { query: text::query_from_args(&words), cwd, session_id: session, kinds, limit }).await?;
    if r.indexing {
        eprintln!("porchr: {}", t!("cli.search.indexing"));
    }
    let color = !json_out && std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    for h in &r.hits {
        if json_out {
            println!("{}", serde_json::to_string(h)?);
        } else {
            println!("{}", text::search_line(h, &text::local_time(h.ts), color));
        }
    }
    if r.hits.is_empty() && !json_out {
        println!("{}", t!("cli.search.nothing"));
    }
    if r.more {
        eprintln!("porchr: {}", t!("cli.search.more", n = r.hits.len()));
    }
    Ok(())
}

async fn cmd_reindex(paths: &Paths) -> Result<()> {
    if Client::connect(paths, false).await.is_ok() {
        bail!("{}", t!("cli.reindex.core_running"));
    }
    paths.ensure_dirs()?;
    let index = porchr_index_sqlite::SqliteIndex::open(&paths.index_db())?;
    let n = hub::reindex(paths, Arc::new(index))?;
    println!("{}", t!("cli.reindex.done", n = n, path = paths.index_db().display()));
    Ok(())
}

#[cfg(test)]
mod daemon_tests {
    use super::claim_socket;

    /// 다른 상태 폴더로 띄운 코어(`PORCHR_STATE_DIR`만 바꾼 것)가 기본 소켓을 쓰면, 그 상태 폴더의 잠금은 쥐어도
    /// 소켓은 도는 다른 코어의 것이다. 지우면 그 코어는 돌면서도 아무도 닿지 못한다. 소켓 옆 잠금 파일로 가른다
    /// (붙어 보면 동시에 뜬 두 코어, 받지 못하는 멈춘 코어, Linux에서 끝없이 기다리는 connect를 잘못 다룬다)
    #[test]
    fn a_socket_that_a_running_core_holds_is_not_taken_over() {
        let dir = std::env::temp_dir().join(format!("porchr-sock-{}-{}", std::process::id(), porchr_core::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("core.sock");
        // 도는 코어: 자리를 쥐고 소켓을 열었다
        let running = claim_socket(&sock).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        assert!(claim_socket(&sock).is_err(), "도는 코어가 있으면 띄우지 않는다");
        assert!(sock.exists(), "그 코어의 소켓은 그대로");
        // 죽은 코어: 잠금은 풀리고 소켓 파일만 남는다
        drop((running, listener));
        let again = claim_socket(&sock).unwrap();
        assert!(std::fs::symlink_metadata(&sock).is_err(), "죽은 코어가 남긴 소켓은 지운다");
        drop(again);
        // 깨진 symlink도 지운다 (exists()는 false라 전에는 bind가 실패했다)
        std::os::unix::fs::symlink(dir.join("없는 곳"), &sock).unwrap();
        let _held = claim_socket(&sock).unwrap();
        assert!(std::fs::symlink_metadata(&sock).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod prompt_image_tests {
    use super::read_prompt_images;
    use base64::Engine;

    /// `porchr prompt --image`: 형식은 파일 머리로, 바이트 그대로 base64, 이름은 차례대로. 그림이 아니거나 못 읽으면 보내지 않는다
    #[test]
    fn image_files_become_prompt_images_in_order() {
        let dir = std::env::temp_dir().join(format!("porchr-prompt-images-{}-{}", std::process::id(), porchr_core::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let (png, gif) = (b"\x89PNG\r\n\x1a\n\0\0".as_slice(), b"GIF89a\x01\x00".as_slice());
        // 확장자는 보지 않는다
        std::fs::write(dir.join("a.gif"), png).unwrap();
        std::fs::write(dir.join("b"), gif).unwrap();
        std::fs::write(dir.join("note.txt"), "글").unwrap();
        let images = read_prompt_images(&[dir.join("a.gif"), dir.join("b")]).unwrap();
        let got: Vec<(&str, &str, Vec<u8>)> = images
            .iter()
            .map(|i| (i.mime_type.as_str(), i.name.as_deref().unwrap(), base64::engine::general_purpose::STANDARD.decode(&i.data).unwrap()))
            .collect();
        assert_eq!(got, [("image/png", "Image #1", png.to_vec()), ("image/gif", "Image #2", gif.to_vec())]);
        assert!(read_prompt_images(&[dir.join("a.gif"), dir.join("note.txt")]).is_err(), "그림이 아닌 파일");
        assert!(read_prompt_images(&[dir.join("없는 파일")]).is_err());
        assert!(read_prompt_images(&[]).unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod i18n_tests {
    porchr_client::i18n_check_tests!();

    #[test]
    fn help_follows_the_language() {
        use clap::CommandFactory;
        // 전역 언어는 다른 시험이 Ko로 못 박는다: 영어는 locale을 직접 준 글과 맞댄다
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let mut cmd = super::Cli::command();
        let about = cmd.get_about().map(|s| s.to_string());
        assert_eq!(about.as_deref(), Some("porchr: 코딩 에이전트 CLI를 UI와 떼어 부린다"));
        let search = cmd.find_subcommand_mut("search").unwrap();
        let long = search.get_long_about().unwrap().to_string();
        assert!(long.starts_with(&*t!("help.search")) && long.ends_with(&*t!("help.search.more")), "{long}");
        assert_ne!(t!("help.about", locale = "en"), t!("help.about", locale = "ko"));
    }
}

#[cfg(test)]
mod ls_tests {
    use porchr_proto::{SessionInfo, SessionState};

    fn info(id: &str, created_ts: u64, parent: Option<&str>) -> SessionInfo {
        SessionInfo {
            session_id: id.into(),
            agent: "claude".into(),
            cwd: "/".into(),
            state: SessionState::Idle,
            last_seq: 0,
            created_ts,
            started: false,
            permission_mode: None,
            pending_permissions: vec![],
            pending_elicitations: vec![],
            title: None,
            title_source: None,
            order: None,
            updated_ts: None,
            cleared_from: None,
            cleared_to: vec![],
            agent_session_id: None,
            forked_from: None,
            adopted_from: None,
            forked_to: vec![],
            parent_session_id: parent.map(String::from),
            spawned_by: None,
            queued_messages: 0,
            flow_id: None,
            flow_step: None,
            flow_step_name: None,
            deleting: false,
            tokens: None,
            spec: None,
            launch_permission_mode: None,
            agent_permission_mode: None,
            turn: None,
            background_task_count: 0,
            compactions: 0,
        }
    }

    /// `porchr spec <세션>` 보기: 코어처럼 전체 id, 겹치지 않는 앞부분(4글자 이상)
    #[test]
    fn spec_finds_a_session_like_the_core() {
        let list = || vec![info("abcd1111", 1, None), info("abcd2222", 2, None), info("abc", 3, None)];
        let id = |key: &str| super::find_session(list(), key).map(|i| i.session_id).map_err(|e| e.to_string());
        assert_eq!(id("abcd1"), Ok("abcd1111".into()));
        assert_eq!(id("abc"), Ok("abc".into()), "전체 id는 4글자보다 짧아도");
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        assert_eq!(id("abcd"), Err("abcd 로 시작하는 세션이 여러 개다".into()));
        assert_eq!(id("ab"), Err("세션이 없다: ab (앞 4글자 이상을 쓴다)".into()));
        assert_eq!(id("ffff"), Err("세션이 없다: ffff".into()));
    }

    /// `porchr spec` 줄: 모델·effort와 정한 곳, 권한 모드 (정하지 않았으면 띄울 때 정하나 CLI 자기 설정인가), 턴 끝·다름 표시
    #[test]
    fn spec_lines_show_values_origins_and_marks() {
        use porchr_proto::{AgentSpec, ValueOrigin};
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        assert_eq!(crate::text::spec_show(&info("a", 1, None)), "model 넘기지 않음 · effort 넘기지 않음 · permission 띄울 때 정함");
        // 띄울 때 넘길 모드를 코어가 알리면 그 모드와 정한 곳
        let at_launch = |mode: &str, origin| SessionInfo { launch_permission_mode: Some(porchr_proto::EffectiveMode { mode: mode.into(), origin }), ..info("a", 1, None) };
        assert_eq!(
            crate::text::spec_show(&at_launch("auto", ValueOrigin::Config)),
            "model 넘기지 않음 · effort 넘기지 않음 · permission auto (설정 파일, 띄울 때 정함)"
        );
        assert_eq!(
            crate::text::spec_show(&at_launch("default", ValueOrigin::Setup)),
            "model 넘기지 않음 · effort 넘기지 않음 · permission manual (처음 실행 답, 띄울 때 정함)"
        );
        let spec = AgentSpec {
            model: Some("opus".into()),
            model_origin: Some(ValueOrigin::Session),
            effort: Some("high".into()),
            effort_origin: Some(ValueOrigin::Config),
            pending: true,
            model_differs: true,
            ..Default::default()
        };
        let i = SessionInfo { started: true, spec: Some(spec.clone()), ..info("a", 1, None) };
        assert_eq!(
            crate::text::spec_show(&i),
            "model opus (세션 옵션) · effort high (설정 파일) · permission 넘기지 않음 (CLI 자기 설정) · 턴 끝에 보냄 · 에이전트가 알린 모델이 다르다"
        );
        let r = porchr_proto::rpc::SpecSetResult { spec, delivery: Some(porchr_proto::SpecDelivery::TurnEnd), reported: None, permission_mode: None, failed: vec![] };
        assert_eq!(crate::text::spec_set_lines(&r), ["model opus (세션 옵션) · effort high (설정 파일)", "턴 끝에 보냄 · 에이전트가 알린 모델이 다르다"]);
    }

    /// porchr#25: 지우는 중인 세션은 줄 끝에 표시 (두 언어)
    #[test]
    fn a_session_being_deleted_is_marked() {
        assert_eq!(super::ls_marks(&info("a", 1, None)), "");
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        let deleting = SessionInfo { deleting: true, queued_messages: 2, ..info("a", 1, None) };
        assert_eq!(super::ls_marks(&deleting), " 우편함=2 지우는중");
        assert_eq!(t!("cli.ls.deleting", locale = "en"), "deleting");
    }

    /// `porchr rm`이 기다리는 끝: sessions.removed(옮긴 곳, 옛 코어는 없다)·sessions.delete_failed(코드·까닭), changes.missed면 목록을 바로 본다
    #[test]
    fn rm_reads_the_end_of_each_deletion() {
        use porchr_proto::rpc::{notify, Notification};
        let n = |method: &str, params: serde_json::Value| Notification { jsonrpc: "2.0".into(), method: method.into(), params };
        let mut ends = super::DeleteEnds::default();
        assert!(!ends.note(n(notify::SESSIONS_REMOVED, serde_json::json!({"sessionId": "a", "trashPath": "/t/a"}))));
        ends.note(n(notify::SESSIONS_REMOVED, serde_json::json!({"sessionId": "old"})));
        ends.note(n(notify::SESSIONS_DELETE_FAILED, serde_json::json!({"sessionId": "b", "code": 1015, "message": "못 옮겼다"})));
        assert!(!ends.note(n(notify::SESSIONS_CHANGED, serde_json::json!({"sessionId": "c"}))));
        // 이 연결이 알림을 받지 못했다: 끝이 빠졌을 수 있어 목록을 바로 본다
        assert!(ends.note(n(notify::CHANGES_MISSED, serde_json::json!({"missed": 3}))));
        assert_eq!(ends.end("a"), Some(Ok(Some("/t/a".into()))));
        assert_eq!(ends.end("old"), Some(Ok(None)), "옛 코어는 옮긴 곳을 보내지 않는다 (답의 옮길 곳을 쓴다)");
        assert_eq!(ends.end("b"), Some(Err((1015, "못 옮겼다".into()))));
        assert_eq!(ends.end("c"), None);
    }

    /// 세션 `id`: 폴더 `cwd`, 순서 값 `order` (None이면 옛 코어: 만든 시각 `created`로)
    fn at(id: &str, cwd: &str, order: Option<u64>, created: u64, parent: Option<&str>) -> SessionInfo {
        SessionInfo { cwd: cwd.into(), order, ..info(id, created, parent) }
    }

    /// 모든 UI와 같은 차례: 폴더(폴더 차례에 적힌 것 → 나머지는 이름순) → 그 안의 main(순서 값이 큰 것이 위, 같으면 세션 id가 큰 것이 위)
    /// → 그 main의 sub(같은 규칙)는 main 바로 뒤. 없는 부모를 가리키는 sub는 main처럼
    #[test]
    fn ls_follows_the_tree_order() {
        let list = vec![
            at("a", "/x", Some(1), 1, None),
            at("b", "/x", Some(2), 2, None),
            at("e", "/x", Some(2), 3, None),
            at("c", "/y", Some(5), 4, None),
            at("d", "/a", None, 9, None),
            at("a1", "/x", Some(3), 5, Some("a")),
            at("a2", "/x/sub", Some(4), 6, Some("a")),
            at("b1", "/x", Some(1), 7, Some("b")),
            at("x1", "/x", Some(7), 8, Some("gone")),
        ];
        let folders = ["/y".to_string(), "/없는 폴더".to_string()];
        let ids: Vec<String> = super::tree_order(list, &folders).into_iter().map(|i| i.session_id).collect();
        assert_eq!(ids, ["c", "d", "x1", "e", "b", "b1", "a", "a2", "a1"]);
    }
}

#[cfg(test)]
mod handoff_tests {
    use porchr_proto::rpc::TurnResult;

    fn turn(stop: &str, text: Option<&str>) -> TurnResult {
        TurnResult { turn_start_seq: 1, seq: 5, stop_reason: stop.into(), is_error: false, end: Default::default(), text: text.map(String::from) }
    }

    /// `usage.get`을 모르는 옛 코어면 날것 오류(`unknown method … (code -32601)`) 대신 코어를 다시 띄우라는 안내.
    /// 다른 오류는 그대로
    #[test]
    fn usage_on_an_old_core_says_to_restart_it() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        // 클라이언트의 RPC 오류 글: `<글> (code <코드>)`, 한국어는 `(코드 <코드>)` (porchr-client `rpc.error`)
        for old in ["unknown method: usage.get (code -32601)", "모르는 메서드: usage.get (코드 -32601)"] {
            let e = super::usage_error(anyhow::anyhow!("{old}")).to_string();
            assert!(e.contains("usage.get을 모른다") && e.contains("porchr stop"), "{e}");
        }
        assert_eq!(super::usage_error(anyhow::anyhow!("x (코드 -32603)")).to_string(), "x (코드 -32603)");
    }

    /// 끝난 턴이 사용자 멈춤으로 글 없이 끝났는데 "아직 끝난 턴이 없다"고 했다
    #[test]
    fn last_report_tells_no_turn_from_a_turn_without_text() {
        porchr_client::lang::pin(porchr_client::lang::Lang::Ko);
        assert_eq!(super::last_report(Some(turn("end_turn", Some("보고")))).unwrap(), "보고");
        let none = super::last_report(None).unwrap_err().to_string();
        assert!(none.contains("아직 끝난 턴이 없다"), "{none}");
        for text in [None, Some("  \n")] {
            let e = super::last_report(Some(turn("cancelled", text))).unwrap_err().to_string();
            assert!(e.contains("마지막으로 끝난 턴(cancelled)은 마지막 도구 호출 뒤에 에이전트 글이 없다") && !e.contains("아직"), "{e}");
        }
    }
}
