#!/usr/bin/env python3
"""End-to-end check of auto sync: `zbazel lsp` against real Bazel.

Talks to `zbazel lsp` like Zed does, on the sample monorepo:

1. on startup it syncs (removed .classpath files come back), with progress,
2. a new package in the project view + a watched-file event for its BUILD file
   gives a second sync that creates the new project and reports it,
3. shutdown/exit is clean.

Usage: zbazel_lsp_e2e.py --workspace DIR [--zbazel PATH]
Standard library only.
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

TIMEOUT = 900


class Server:
    def __init__(self, cmd, cwd, env=None):
        self.proc = subprocess.Popen(
            cmd, cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=sys.stderr
        )
        self.messages = []
        self.cond = threading.Condition()
        threading.Thread(target=self._reader, daemon=True).start()

    def send(self, message):
        body = json.dumps(message).encode()
        self.proc.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        self.proc.stdin.flush()

    def _reader(self):
        while True:
            length = None
            while True:
                line = self.proc.stdout.readline()
                if not line:
                    return
                line = line.strip()
                if not line:
                    break
                if line.lower().startswith(b"content-length:"):
                    length = int(line.split(b":")[1])
            msg = json.loads(self.proc.stdout.read(length))
            if "id" in msg and "method" in msg:
                self.send({"jsonrpc": "2.0", "id": msg["id"], "result": None})
            method = msg.get("method")
            if method == "$/progress":
                value = msg["params"]["value"]
                print(f"[progress] {value.get('kind')}: {value.get('title', '')} {value.get('message', '')}", flush=True)
            elif method in ("window/showMessage", "window/logMessage"):
                print(f"[{method}] {msg['params']['message']}", flush=True)
            with self.cond:
                self.messages.append(msg)
                self.cond.notify_all()

    def wait_for(self, what, predicate, timeout=TIMEOUT):
        deadline = time.time() + timeout
        with self.cond:
            while not predicate(self.messages):
                remaining = deadline - time.time()
                if remaining <= 0 or self.proc.poll() is not None:
                    sys.exit(f"FAILED: timed out waiting for {what}")
                self.cond.wait(min(remaining, 5))
            return list(self.messages)


def ends(messages):
    return [
        m["params"]["value"]
        for m in messages
        if m.get("method") == "$/progress" and m["params"]["value"].get("kind") == "end"
    ]


def shown(messages):
    return [m["params"]["message"] for m in messages if m.get("method") == "window/showMessage"]


SLOW_BAZEL = """#!/bin/sh
# The first background-sync command hangs like a long sync; Ctrl+C (SIGINT)
# makes it exit with Bazel's "interrupted" code 8. Everything else is Bazel.
case " $* " in
  *" --tool_tag=zbazel-sync "*)
    if [ ! -e "$SLOW_MARK" ]; then
      touch "$SLOW_MARK"
      trap 'exit 8' INT
      sleep 120 &
      wait $!
      exit 8
    fi ;;
esac
exec bazel "$@"
"""


def yield_check(ws, zbazel):
    """A ▶ command started during a background sync doesn't wait for it: it
    interrupts the sync, runs at once, and the sync resumes afterwards."""
    import tempfile

    failures = []
    tmp = Path(tempfile.mkdtemp(prefix="zbazel-yield-"))
    wrapper = tmp / "slow-bazel"
    wrapper.write_text(SLOW_BAZEL)
    wrapper.chmod(0o755)
    env = dict(os.environ, ZBAZEL_BAZEL=str(wrapper), SLOW_MARK=str(tmp / "slowed"))
    server = Server([zbazel, "lsp"], ws, env=env)
    server.send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "processId": None,
        "rootUri": ws.as_uri(),
        "capabilities": {"window": {"workDoneProgress": True}},
    }})
    server.send({"jsonrpc": "2.0", "method": "initialized", "params": {}})
    pid_file = ws / ".eclipse/zbazel/sync.pid"
    deadline = time.time() + 120
    while not (pid_file.is_file() and (tmp / "slowed").exists()) and time.time() < deadline:
        time.sleep(0.2)
    if not pid_file.is_file():
        failures.append("the background sync never started a Bazel command")

    started = time.time()
    build = subprocess.run(
        [zbazel, "build", f"--file={ws / 'platform/src/main/java/com/acme/platform/Money.java'}"],
        cwd=ws, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    took = time.time() - started
    print(build.stdout[-1500:], flush=True)
    print(f"user build took {took:.1f}s (the slowed sync would have taken 120s)", flush=True)
    if build.returncode != 0:
        failures.append(f"user build failed ({build.returncode})")
    if "paused the Java sync" not in build.stdout:
        failures.append("the user build did not pause the sync")
    if took > 90:
        failures.append(f"the user build waited for the sync ({took:.0f}s)")

    msgs = server.wait_for("resumed sync", lambda m: any("Java projects" in e.get("message", "") for e in ends(m)))
    print("sync progress ends:", [e.get("message") for e in ends(msgs)], flush=True)
    if not ends(msgs) or "paused for your Bazel command" not in ends(msgs)[0].get("message", ""):
        failures.append(f"the first sync wasn't reported as paused: {ends(msgs)}")
    if any("failed" in s for s in shown(msgs)):
        failures.append(f"a paused sync was reported as failed: {shown(msgs)}")
    server.send({"jsonrpc": "2.0", "id": 2, "method": "shutdown"})
    server.send({"jsonrpc": "2.0", "method": "exit"})
    server.proc.wait(timeout=60)
    return failures


def automatic_view_check(ws, zbazel):
    """No project view can be chosen (the team view is hidden): opening a
    service file must import the service and the platform library it depends
    on, as source projects, without any command."""
    failures = []
    team_view = ws / "tools/ide/orders.bazelproject"
    hidden = team_view.with_suffix(".hidden")
    team_view.rename(hidden)
    (ws / ".eclipse/.bazelproject").unlink(missing_ok=True)
    for f in ("platform/.project", "services/orders/.project"):
        (ws / f).unlink(missing_ok=True)
    try:
        server = Server([zbazel, "lsp"], ws)
        server.send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "processId": None,
            "rootUri": ws.as_uri(),
            "capabilities": {
                "window": {"workDoneProgress": True},
                "workspace": {"didChangeWatchedFiles": {"dynamicRegistration": True}},
            },
        }})
        server.send({"jsonrpc": "2.0", "method": "initialized", "params": {}})
        view = ws / ".eclipse/.bazelproject"
        deadline = time.time() + 60
        while not view.is_file() and time.time() < deadline:
            time.sleep(0.5)
        print("automatic view at startup:\n" + view.read_text(), flush=True)
        if "zbazel: automatic project view" not in view.read_text():
            failures.append("no automatic project view was created")

        service = ws / "services/orders/src/main/java/com/acme/orders/OrderService.java"
        server.send({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": service.as_uri(), "languageId": "java", "version": 1, "text": service.read_text()}}})
        msgs = server.wait_for("sync of the automatic view", lambda m: len(ends(m)) >= 1)
        print("automatic view sync:", ends(msgs)[0], flush=True)
        print("automatic view now:\n" + view.read_text(), flush=True)
        directories = view.read_text().split("directories:")[1].split("derive_targets")[0].split()
        for d in ("services/orders", "platform"):
            if d not in directories:
                failures.append(f"automatic view lacks {d}: {directories}")
        classpath = ws / "services/orders/.classpath"
        if not classpath.is_file() or 'path="/platform"' not in classpath.read_text():
            failures.append("the service doesn't reference the platform project (source)")
        server.send({"jsonrpc": "2.0", "id": 2, "method": "shutdown"})
        server.send({"jsonrpc": "2.0", "method": "exit"})
        server.proc.wait(timeout=60)
    finally:
        hidden.rename(team_view)
        (ws / ".eclipse/.bazelproject").unlink(missing_ok=True)
        subprocess.run([zbazel, "java", "init"], cwd=ws, check=True)
        subprocess.run([zbazel, "java", "sync"], cwd=ws, check=True)
    return failures


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--workspace", required=True)
    ap.add_argument("--zbazel", default="zbazel")
    args = ap.parse_args()
    ws = Path(args.workspace).resolve()

    for f in ws.glob("**/.classpath"):
        if "bazel-" not in str(f.relative_to(ws)):
            f.unlink()
    new_pkg = ws / "platform/extra"
    shutil.rmtree(new_pkg, ignore_errors=True)

    server = Server([args.zbazel, "lsp"], ws)
    server.send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "processId": None,
        "rootUri": ws.as_uri(),
        "capabilities": {
            "window": {"workDoneProgress": True},
            "workspace": {"didChangeWatchedFiles": {"dynamicRegistration": True}},
        },
    }})
    server.send({"jsonrpc": "2.0", "method": "initialized", "params": {}})

    failures = []
    msgs = server.wait_for("startup sync", lambda m: len(ends(m)) >= 1)
    print("startup sync:", ends(msgs)[0], flush=True)
    if "failed" in ends(msgs)[0].get("message", ""):
        failures.append(f"startup sync failed: {shown(msgs)}")
    for f in ("platform/.classpath", "services/orders/.classpath"):
        if not (ws / f).is_file():
            failures.append(f"startup sync didn't write {f}")
    if not any(m.get("method") == "client/registerCapability" for m in msgs):
        failures.append("no file watchers registered")
    # .zed/tasks.json is generated without any command, calling zbazel by path.
    tasks_file = ws / ".zed/tasks.json"
    server.wait_for("tasks message", lambda m: any("Bazel tasks are set up" in s for s in shown(m)), timeout=60)
    if not tasks_file.is_file():
        failures.append(".zed/tasks.json was not generated")
    else:
        tasks = json.loads("\n".join(l for l in tasks_file.read_text().splitlines() if not l.startswith("//")))
        commands = {t["command"] for t in tasks}
        print("task commands:", commands, flush=True)
        if len(commands) != 1 or not os.path.isabs(commands.pop()):
            failures.append(f"tasks don't call zbazel by absolute path: {commands}")
        if not any("java-test-method" in t.get("tags", []) for t in tasks):
            failures.append("no task for the Java test ▶ button")

    # A new package inside the view.
    src = new_pkg / "src/main/java/com/acme/platform/extra"
    src.mkdir(parents=True)
    (src / "Extra.java").write_text(
        "package com.acme.platform.extra;\n\n"
        "import com.acme.platform.Money;\n\n"
        "public class Extra {\n  public static Money zero() { return new Money(0, \"EUR\"); }\n}\n"
    )
    (new_pkg / "BUILD.bazel").write_text(
        'load("@rules_java//java:defs.bzl", "java_library")\n\n'
        'java_library(\n    name = "extra",\n    srcs = glob(["src/main/java/**/*.java"]),\n'
        '    deps = ["//platform"],\n)\n'
    )
    server.send({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles", "params": {
        "changes": [{"uri": (new_pkg / "BUILD.bazel").as_uri(), "type": 1}]
    }})
    msgs = server.wait_for("sync after BUILD change", lambda m: len(ends(m)) >= 2)
    print("second sync:", ends(msgs)[1], flush=True)
    classpath = new_pkg / ".classpath"
    if not classpath.is_file():
        failures.append("new package got no project")
    elif 'path="/platform"' not in classpath.read_text():
        failures.append("new project doesn't reference the platform project:\n" + classpath.read_text())
    if not any("platform.extra" in s for s in shown(msgs)):
        failures.append(f"new project not reported: {shown(msgs)}")

    # A syntax error in the platform BUILD file: the sync fails analysis for
    # platform and orders, and must keep both projects instead of removing them.
    platform_build = ws / "platform/BUILD.bazel"
    original = platform_build.read_text()
    try:
        platform_build.write_text(original + "\njava_library(name = \"broken\"\n")
        server.send({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles", "params": {
            "changes": [{"uri": platform_build.as_uri(), "type": 2}]
        }})
        msgs = server.wait_for("sync with a broken BUILD file", lambda m: len(ends(m)) >= 3)
        print("sync with broken BUILD:", ends(msgs)[2], flush=True)
        for f in ("platform/.project", "platform/.classpath", "services/orders/.project"):
            if not (ws / f).is_file():
                failures.append(f"broken BUILD file removed {f}")
        if not any("errors" in s for s in shown(msgs)):
            failures.append(f"no warning about the failed sync: {shown(msgs)}")
    finally:
        platform_build.write_text(original)
    server.send({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles", "params": {
        "changes": [{"uri": platform_build.as_uri(), "type": 2}]
    }})
    msgs = server.wait_for("sync after fixing the BUILD file", lambda m: len(ends(m)) >= 4)
    print("sync after fix:", ends(msgs)[3], flush=True)

    # Removing the package again removes its project.
    (new_pkg / "BUILD.bazel").unlink()
    server.send({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles", "params": {
        "changes": [{"uri": (new_pkg / "BUILD.bazel").as_uri(), "type": 3}]
    }})
    msgs = server.wait_for("sync after BUILD removal", lambda m: len(ends(m)) >= 5)
    print("sync after removal:", ends(msgs)[4], flush=True)
    if (new_pkg / ".project").exists():
        failures.append("project of the removed package is still there")

    server.send({"jsonrpc": "2.0", "id": 2, "method": "shutdown"})
    server.send({"jsonrpc": "2.0", "method": "exit"})
    code = server.proc.wait(timeout=60)
    if code != 0:
        failures.append(f"exit code {code}")

    shutil.rmtree(new_pkg, ignore_errors=True)
    failures += automatic_view_check(ws, args.zbazel)
    failures += yield_check(ws, args.zbazel)
    if failures:
        log = ws / ".eclipse/zbazel/sync.log"
        if log.exists():
            print("\nsync.log (last 60 lines):\n" + "\n".join(log.read_text().splitlines()[-60:]))
        print("\nFAILED:\n  " + "\n  ".join(failures))
        sys.exit(1)
    print("\nOK: auto sync on startup and on BUILD changes; automatic project view; sync gives way to user commands.")


if __name__ == "__main__":
    main()
