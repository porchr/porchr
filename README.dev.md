# 개발 안내 (porchr 코어)

> 설계: `../porchr-meta/docs/` (P1 계획 `p1-plan.md`, ADR-0010~0015)

## crate

| crate | 하는 것 |
|---|---|
| `porchr-proto` | 공개 계약: 메시지·이벤트 타입 (ACP v1 모양 + porchr 확장), 프로토콜 버전 |
| `porchr-client` | JSON-RPC 클라이언트, 파일 위치, 버전 확인 (`Compat`). porchr CLI와 porchr-ui가 같이 쓴다 |
| `porchr-core` | 세션, 허브, RPC 서버, JSONL 이벤트 저장, 경계 trait (`AgentAdapter`, `Index`) |
| `porchr-claude` | Claude Code 어댑터 (stream-json) |
| `porchr-index-sqlite` | 다시 만들 수 있는 색인 (SQLite) |
| `porchr` | 바이너리: `porchr daemon`과 CLI |

## 시험

```sh
cargo test --workspace            # 단위·계약 시험 (ACP 모양, 스키마 스냅샷 포함)
cargo clippy --workspace --all-targets
cargo build && bash tests/e2e_fake.sh   # 가짜 claude로 코어 전체 (구독 사용량 없음)
```

- **공개 계약을 바꿨으면** `PORCHR_UPDATE_SCHEMA=1 cargo test -p porchr-proto --test schema`로 `schema/protocol.json`을 다시 쓴다. 무언가를 지웠으면 `PROTOCOL_VERSION`을 올려야 시험이 통과한다 (ADR-0012)
- 실제 claude 시험은 필요할 때만 하고 횟수를 적는다 (`porchr-meta/docs/p1-plan.md` 5장)
- 녹화(`fixtures/claude/`)를 새로 넣을 때는 경로·계정·이메일을 가린다 (`fixtures/README.md`)
