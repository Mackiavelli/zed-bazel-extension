#!/usr/bin/env python3
"""End-to-end check of Java support: stock jdtls + `zbazel java sync`.

Expects `zbazel java sync` to have run in the workspace (it writes the Eclipse
projects). Starts unmodified jdtls the way Zed does with this extension
(initialization options from tests/jdtls-options.json, the Lombok agent) on
the sample monorepo, then checks what a developer sees in Zed:

1. jdtls imported the generated projects for the project view's packages,
2. the service file compiles without errors (Bazel classpath + Lombok),
3. Ctrl+click on a platform class opens platform/.../Money.java (real source),
4. Ctrl+click on a Lombok-generated getter lands in that same file.

Usage:
  jdtls_e2e.py --jdtls DIR --lombok JAR --workspace DIR [--log-dir DIR]
Standard library only.
"""

import argparse
import json
import os
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
TIMEOUT = int(os.environ.get("E2E_TIMEOUT", "1200"))


class Client:
    def __init__(self, cmd, cwd, workspace_config):
        self.proc = subprocess.Popen(
            cmd, cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=sys.stderr
        )
        self.workspace_config = workspace_config
        self.next_id = 0
        self.responses = {}
        self.cond = threading.Condition()
        self.notifications = queue.Queue()
        self.diagnostics = {}
        self.statuses = []
        self.log = []
        self.registrations = []
        threading.Thread(target=self._reader, daemon=True).start()

    def _send(self, message):
        body = json.dumps(message).encode()
        self.proc.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        self.proc.stdin.flush()

    def _read_message(self):
        length = None
        while True:
            line = self.proc.stdout.readline()
            if not line:
                return None
            line = line.strip()
            if not line:
                break
            if line.lower().startswith(b"content-length:"):
                length = int(line.split(b":")[1])
        return json.loads(self.proc.stdout.read(length))

    def _reader(self):
        while True:
            msg = self._read_message()
            if msg is None:
                return
            if "id" in msg and "method" in msg:
                self._answer_server_request(msg)
            elif "id" in msg:
                with self.cond:
                    self.responses[msg["id"]] = msg
                    self.cond.notify_all()
            else:
                self._notification(msg)

    def _answer_server_request(self, msg):
        method = msg["method"]
        if method == "workspace/configuration":
            result = []
            for item in msg["params"]["items"]:
                section = item.get("section")
                value = self.workspace_config
                for part in (section.split(".") if section else []):
                    value = value.get(part, {}) if isinstance(value, dict) else {}
                result.append(value)
        else:
            if method == "client/registerCapability":
                self.registrations.extend(msg["params"].get("registrations", []))
            result = None  # registerCapability, workDoneProgress/create, ...
        self._send({"jsonrpc": "2.0", "id": msg["id"], "result": result})

    def _notification(self, msg):
        method = msg.get("method")
        params = msg.get("params", {})
        if method == "textDocument/publishDiagnostics":
            with self.cond:
                self.diagnostics[params["uri"]] = params["diagnostics"]
                self.cond.notify_all()
        elif method == "language/status":
            self.statuses.append(params)
            print(f"[jdtls status] {params.get('type')}: {params.get('message')}", flush=True)
        elif method in ("window/logMessage", "window/showMessage"):
            text = params.get("message", "")
            self.log.append(text)
            if params.get("type") == 1:
                print(f"[jdtls error] {text}", flush=True)  # full trace, incl. "Caused by"
            elif "bazel" in text.lower():
                print(f"[jdtls] {text[:400]}", flush=True)

    def request(self, method, params, timeout=TIMEOUT):
        self.next_id += 1
        rid = self.next_id
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        deadline = time.time() + timeout
        with self.cond:
            while rid not in self.responses:
                remaining = deadline - time.time()
                if remaining <= 0 or self.proc.poll() is not None:
                    raise TimeoutError(f"{method}: no response")
                self.cond.wait(min(remaining, 5))
        response = self.responses.pop(rid)
        if "error" in response:
            raise RuntimeError(f"{method}: {response['error']}")
        return response.get("result")

    def notify(self, method, params):
        self._send({"jsonrpc": "2.0", "method": method, "params": params})

    def wait_for(self, predicate, what, timeout=TIMEOUT):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if predicate():
                return
            if self.proc.poll() is not None:
                raise RuntimeError(f"jdtls exited while waiting for {what}")
            time.sleep(2)
        raise TimeoutError(f"timed out waiting for {what}")


def uri(path):
    return Path(path).resolve().as_uri()


def position_of(text, needle, occurrence=1):
    index = -1
    for _ in range(occurrence):
        index = text.index(needle, index + 1)
    line = text.count("\n", 0, index)
    column = index - (text.rfind("\n", 0, index) + 1)
    return {"line": line, "character": column + 1}


def project_names(client):
    return client.request(
        "workspace/executeCommand", {"command": "java.project.getAll", "arguments": []}
    ) or []


def wait_projects(client, predicate, timeout=120):
    deadline = time.time() + timeout
    while time.time() < deadline:
        projects = project_names(client)
        if predicate(projects):
            return True
        time.sleep(3)
    return False


def zbazel_sync(workspace, proxy_dir):
    env = dict(os.environ)
    if proxy_dir:
        env["ZBAZEL_JDTLS_PROXY_DIR"] = str(proxy_dir)
    out = subprocess.run(
        ["zbazel", "java", "sync"], cwd=workspace, env=env, text=True,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    print(out.stdout[-3000:], flush=True)
    return out.stdout


DEEP = "platform/deep/l2/l3/l4/l5"  # 6 levels: below jdtls's project scan depth (5)


def add_package(workspace, rel, java_pkg):
    pkg = workspace / rel
    src = pkg / "src/main/java" / java_pkg.replace(".", "/")
    src.mkdir(parents=True, exist_ok=True)
    (src / "Extra.java").write_text(
        f"package {java_pkg};\n\nimport com.acme.platform.Money;\n\n"
        "public class Extra {\n  public static Money zero() { return new Money(0, \"EUR\"); }\n}\n"
    )
    (pkg / "BUILD.bazel").write_text(
        'load("@rules_java//java:defs.bzl", "java_library")\n\n'
        'java_library(name = "extra", srcs = glob(["src/main/java/**/*.java"]), deps = ["//platform"])\n'
    )
    return pkg


def deep_project_check(client, workspace, proxy_dir):
    """The deep package was synced before jdtls started; its startup scan
    doesn't reach it, the next sync makes jdtls import it."""
    failures = []
    pkg = workspace / DEEP
    try:
        at_start = any(DEEP in p for p in project_names(client))
        print(f"deep project found by jdtls's own startup scan: {at_start}", flush=True)
        zbazel_sync(workspace, proxy_dir)
        if proxy_dir and not wait_projects(client, lambda ps: any(DEEP in p for p in ps)):
            failures.append(f"deep project {DEEP} was not imported after a sync")
        (pkg / "BUILD.bazel").unlink()
        zbazel_sync(workspace, proxy_dir)
        if proxy_dir and not wait_projects(client, lambda ps: not any(DEEP in p for p in ps)):
            failures.append(f"removed deep project {DEEP} is still imported")
    finally:
        shutil.rmtree(workspace / "platform/deep", ignore_errors=True)
    return failures


def new_project_check(client, workspace, proxy_dir):
    """A package added while jdtls runs: `zbazel java sync` tells jdtls through
    the Java extension's proxy, so it is imported without a restart; removing
    it again drops the project."""
    failures = []
    pkg = workspace / "platform/extra"
    src = pkg / "src/main/java/com/acme/platform/extra"
    src.mkdir(parents=True, exist_ok=True)
    (src / "Extra.java").write_text(
        "package com.acme.platform.extra;\n\nimport com.acme.platform.Money;\n\n"
        "public class Extra {\n  public static Money zero() { return new Money(0, \"EUR\"); }\n}\n"
    )
    (pkg / "BUILD.bazel").write_text(
        'load("@rules_java//java:defs.bzl", "java_library")\n\n'
        'java_library(name = "extra", srcs = glob(["src/main/java/**/*.java"]), deps = ["//platform"])\n'
    )
    try:
        out = zbazel_sync(workspace, proxy_dir)
        if proxy_dir and "told jdtls: 1 new" not in out:
            failures.append("zbazel java sync did not reach jdtls through the proxy")
        imported = wait_projects(client, lambda ps: any("platform/extra" in p for p in ps))
        print(f"new project imported without restart: {imported}", flush=True)
        if proxy_dir and not imported:
            failures.append("new project platform/extra was not imported by the running jdtls")
        if imported:
            extra = src / "Extra.java"
            extra_uri = uri(extra)
            client.notify("textDocument/didOpen", {"textDocument": {
                "uri": extra_uri, "languageId": "java", "version": 1, "text": extra.read_text()}})
            try:
                client.wait_for(lambda: extra_uri in client.diagnostics, "diagnostics", timeout=120)
            except TimeoutError:
                pass
            errors = [d["message"] for d in client.diagnostics.get(extra_uri, []) if d.get("severity") == 1]
            if errors:
                failures.append(f"errors in the new project: {errors}")

        (pkg / "BUILD.bazel").unlink()
        zbazel_sync(workspace, proxy_dir)
        if proxy_dir and not wait_projects(
            client, lambda ps: not any("platform/extra" in p for p in ps)
        ):
            failures.append("removed project platform/extra is still imported")
    finally:
        shutil.rmtree(pkg, ignore_errors=True)
    return failures


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--jdtls", required=True, help="unpacked jdt-language-server directory")
    ap.add_argument("--lombok", required=True, help="lombok.jar used as javaagent")
    ap.add_argument("--workspace", required=True, help="Bazel workspace (sample monorepo)")
    ap.add_argument("--proxy", help="java-lsp-proxy binary of Zed's Java extension (run jdtls behind it)")
    ap.add_argument("--log-dir", help="where to keep jdtls messages and its workspace log")
    args = ap.parse_args()

    workspace = Path(args.workspace).resolve()
    options = json.loads((REPO / "tests/jdtls-options.json").read_text())
    tmp = Path(tempfile.mkdtemp(prefix="jdtls-e2e-"))
    options["workspaceFolders"] = [uri(workspace)]
    options["extendedClientCapabilities"] = {"classFileContentsSupport": True}

    config = tmp / "config"
    shutil.copytree(Path(args.jdtls) / "config_linux", config)
    cmd = [
        sys.executable,
        str(Path(args.jdtls) / "bin" / "jdtls"),
        "-configuration", str(config),
        "-data", str(tmp / "data"),
        f"--jvm-arg=-javaagent:{Path(args.lombok).resolve()}",
        "--jvm-arg=-Xmx2g",
    ]
    # A package deeper than jdtls's startup scan, synced before jdtls starts.
    add_package(workspace, DEEP, "com.acme.platform.deep")
    zbazel_sync(workspace, None)

    proxy_dir = None
    if args.proxy:
        # As the Java extension does: java-lsp-proxy <workdir> <bin> [args...],
        # started in the worktree root; it writes <workdir>/proxy/<sha1(root)>.
        proxy_work = tmp / "java-extension-work"
        proxy_work.mkdir()
        proxy_dir = proxy_work / "proxy"
        cmd = [str(Path(args.proxy).resolve()), str(proxy_work)] + cmd
    client = Client(cmd, workspace, options["settings"])

    client.request(
        "initialize",
        {
            "processId": os.getpid(),
            "rootUri": uri(workspace),
            "workspaceFolders": [{"uri": uri(workspace), "name": workspace.name}],
            "capabilities": {
                "workspace": {
                    "configuration": True,
                    "workspaceFolders": True,
                    # Zed supports it; jdtls then registers its file watchers.
                    "didChangeWatchedFiles": {"dynamicRegistration": True},
                },
                "textDocument": {
                    "definition": {"linkSupport": False},
                    "publishDiagnostics": {},
                    "synchronization": {"didSave": True},
                },
                "window": {"workDoneProgress": True},
            },
            "initializationOptions": options,
        },
    )
    client.notify("initialized", {})

    client.wait_for(
        lambda: any(s.get("type") == "ServiceReady" for s in client.statuses), "ServiceReady"
    )
    status = client.request("java/buildWorkspace", True)
    print(f"buildWorkspace: {status}", flush=True)

    failures = []

    # 1. Projects imported from the project view
    projects = client.request(
        "workspace/executeCommand", {"command": "java.project.getAll", "arguments": []}
    ) or []
    print("projects:\n  " + "\n  ".join(projects), flush=True)
    joined = " ".join(projects)
    for expected in ("platform", "orders"):
        if expected not in joined:
            failures.append(f"no imported project for {expected}")

    # 2. Service file has no errors
    service = workspace / "services/orders/src/main/java/com/acme/orders/OrderService.java"
    text = service.read_text()
    service_uri = uri(service)
    client.notify(
        "textDocument/didOpen",
        {"textDocument": {"uri": service_uri, "languageId": "java", "version": 1, "text": text}},
    )
    try:
        client.wait_for(lambda: service_uri in client.diagnostics, "diagnostics", timeout=300)
    except TimeoutError:
        pass  # jdtls sends none for clean files in some versions
    errors = [d for d in client.diagnostics.get(service_uri, []) if d.get("severity") == 1]
    for e in errors:
        failures.append(f"error in OrderService.java line {e['range']['start']['line'] + 1}: {e['message']}")

    # 3. + 4. Navigation into the platform library's source
    money = workspace / "platform/src/main/java/com/acme/platform/Money.java"

    def definition(needle, occurrence=1):
        result = client.request(
            "textDocument/definition",
            {"textDocument": {"uri": service_uri}, "position": position_of(text, needle, occurrence)},
        )
        locations = result if isinstance(result, list) else [result] if result else []
        return [loc.get("uri") or loc.get("targetUri") for loc in locations]

    # The first "getCents" in OrderService.java is in a comment; use the call.
    for needle, occurrence, label in (
        ("Money sum", 1, "class Money"),
        ("getCents", 2, "Lombok getter getCents()"),
    ):
        targets = definition(needle, occurrence)
        print(f"definition of {label}: {targets}", flush=True)
        if uri(money) not in targets:
            failures.append(f"Ctrl+click on {label} went to {targets}, expected {uri(money)}")

    failures += deep_project_check(client, workspace, proxy_dir)
    failures += new_project_check(client, workspace, proxy_dir)

    client.request("shutdown", None, timeout=60)
    client.notify("exit", None)

    if args.log_dir:
        log_dir = Path(args.log_dir)
        log_dir.mkdir(parents=True, exist_ok=True)
        (log_dir / "jdtls-messages.log").write_text("\n".join(client.log))
        internal = tmp / "data" / ".metadata" / ".log"
        if internal.exists():
            shutil.copy(internal, log_dir / "jdtls-workspace.log")

    if failures:
        for classpath in sorted(workspace.glob("**/.classpath")):
            if "bazel-" in str(classpath.relative_to(workspace)):
                continue
            print(f"\n{classpath.relative_to(workspace)}:\n{classpath.read_text()}", flush=True)
        internal = tmp / "data" / ".metadata" / ".log"
        if internal.exists():
            lines = internal.read_text(errors="replace").splitlines()
            print(f"\njdtls workspace log ({len(lines)} lines), errors and context:", flush=True)
            shown = set()
            for i, line in enumerate(lines):
                if re.search(r"!ENTRY .* (ERROR|4) |ERROR|Caused by|aspect|bazel", line, re.I):
                    for j in range(max(0, i - 1), min(len(lines), i + 4)):
                        if j not in shown:
                            shown.add(j)
                            print("  " + lines[j][:500])
                if len(shown) > 400:
                    break
        print("\nFAILED:\n  " + "\n  ".join(failures), flush=True)
        print("\nLast jdtls log lines:\n  " + "\n  ".join(m[:300] for m in client.log[-40:]))
        sys.exit(1)
    print("\nOK: generated projects imported, no errors, Ctrl+click into platform source (incl. Lombok).")


if __name__ == "__main__":
    main()
