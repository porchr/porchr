#!/usr/bin/env python3
"""가짜 OpenAI Responses API. 진짜 codex의 모델 자리에 물린다 (tests/real_codex.sh). 켜면 포트를 한 줄로 낸다.

마지막 사용자 글이 JSON 목록이면 그것이 대본이다: 도구 결과가 온 만큼 나아간다. 상태를 두지 않는다 (하위 에이전트도 저마다 제 대본을 읽는다).
  {"cmd": "…", …}              셸 명령 (나머지 칸은 exec_command의 인자 그대로: sandbox_permissions, yield_time_ms …)
  {"patch": "…"}               apply_patch
  {"tool": [이름, {인자}, 묶음?]}  다른 도구
  {"js": "…"}                  도구를 JS 안에서 부르는 모델(gpt-6부터)의 `exec`
  {"think": "…", "then": 걸음}   생각 요약, 이어서
  {"sleep": 초, "then": 걸음}    답을 늦춘다
  {"text": "…"}                글 (대본이 끝났으면 "done")

환경 변수 MODEL_LOG: 받은 요청을 줄마다 적는 파일
"""
import http.server, json, os, sys, time

LOG = open(os.environ.get("MODEL_LOG", os.devnull), "a", buffering=1)


def text_of(item):
    c = item.get("content")
    # 새 모델의 하위 에이전트에 맡긴 글은 암호화한 칸으로 온다 (여기서는 보낸 글 그대로다)
    return c if isinstance(c, str) else "".join(p.get("text") or p.get("encrypted_content") or "" for p in c or [])


class Model(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def reply(self, code, kind, body):
        self.send_response(code)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except BrokenPipeError:
            pass

    def do_GET(self):
        self.reply(404, "application/json", b"{}")

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)))
        LOG.write(json.dumps(req, ensure_ascii=False) + "\n")
        script, at = [{"text": "no script"}], 0
        for item in req["input"]:
            if item.get("type", "").endswith("_output"):
                at += 1
            elif item.get("role") == "user" or item.get("type") == "agent_message":
                said = text_of(item).strip()
                # porchr가 전하는 글은 틀 안에 있다
                if said.startswith("[porchr]") and " ---\n" in said:
                    said = said.split(" ---\n", 1)[1].rsplit("\n--- end ---", 1)[0]
                if said.startswith("[{"):
                    script, at = json.loads(said), 0
        step, n = script[at] if at < len(script) else {"text": "done"}, len(req["input"])
        out = [{"type": "response.created", "response": {"id": f"resp-{n}"}}]
        done = lambda item: out.append({"type": "response.output_item.done", "item": item})
        while "then" in step:
            if "think" in step:
                item = {"type": "reasoning", "id": f"rs-{n}", "summary": []}
                out.append({"type": "response.output_item.added", "item": item})
                out.append({"type": "response.reasoning_summary_text.delta", "delta": step["think"], "summary_index": 0})
                done({**item, "summary": [{"type": "summary_text", "text": step["think"]}], "encrypted_content": "YQ=="})
            time.sleep(step.get("sleep", 0))
            step = step["then"]
        uid = f"call-{n}-{os.urandom(3).hex()}"
        call = {"type": "function_call", "call_id": uid}
        if "cmd" in step:
            done({**call, "name": "exec_command", "arguments": json.dumps(step)})
        elif "patch" in step:
            done({"type": "custom_tool_call", "call_id": uid, "name": "apply_patch", "input": step["patch"]})
        elif "js" in step:
            done({"type": "custom_tool_call", "call_id": uid, "name": "exec", "input": step["js"]})
        elif "tool" in step:
            name, args, *space = step["tool"]
            done({**call, "name": name, "arguments": json.dumps(args), **({"namespace": space[0]} if space else {})})
        else:
            msg = {"type": "message", "role": "assistant", "id": f"msg-{n}-{os.urandom(3).hex()}"}
            out.append({"type": "response.output_item.added", "item": {**msg, "content": [{"type": "output_text", "text": ""}]}})
            out.extend({"type": "response.output_text.delta", "delta": step["text"][i:i + 8]} for i in range(0, len(step["text"]), 8))
            done({**msg, "content": [{"type": "output_text", "text": step["text"]}]})
        usage = {"input_tokens": 100, "input_tokens_details": {"cached_tokens": 40}, "output_tokens": 20, "output_tokens_details": {"reasoning_tokens": 5}, "total_tokens": 120}
        out.append({"type": "response.completed", "response": {"id": f"resp-{n}", "usage": usage}})
        self.reply(200, "text/event-stream", "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in out).encode())


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
print(server.server_address[1], flush=True)
server.serve_forever()
