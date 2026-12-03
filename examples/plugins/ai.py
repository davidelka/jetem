#!/usr/bin/env python3
"""AI assistant plugin — explains the last command and chats about it.

Press Ctrl-A i to ask Claude about the most recent command. The answer opens in
a panel; type a follow-up there and press Enter to continue the conversation
(follow-ups can be *anything* — the node is a general terminal assistant, not
only a failure explainer). Ctrl-A c translates a natural-language request into a
shell command. Ctrl-A m picks the model (opus / sonnet / haiku / fable); the
default is JETEM_AI_MODEL or opus.

Backend: the **Claude Agent SDK** (`claude-agent-sdk` on PyPI). It drives
your already-logged-in `claude` CLI subscription — no API key. We keep exactly
**one** persistent node (a single `ClaudeSDKClient` session) alive on a
background asyncio loop and pre-warm it at load, so questions answer at model
speed instead of paying cold-start latency each time. The SDK is async; the rest
of the plugin is a synchronous stdin loop, so `Node` bridges the two.

If `claude-agent-sdk` isn't installed the plugin still loads — every AI command
just reports how to install it, rather than crashing.

Installing the SDK: many distributions (Debian/Ubuntu included) mark the system
Python as "externally managed" (PEP 668), so a plain `pip install` is refused and
there is no distro package for this — it lives on PyPI only. Give the plugin its
own virtualenv (built with uv) and point plugins.toml at that interpreter:

    uv venv ~/.config/jetem/venv
    uv pip install --python ~/.config/jetem/venv/bin/python claude-agent-sdk

A venv is tied to the Python it was built with; after a system Python upgrade
the SDK looks missing again — re-run both commands to rebuild it.

Enable via ~/.config/jetem/plugins.toml — note the interpreter is the venv's:
    [[plugin]]
    command = "~/.config/jetem/venv/bin/python /abs/path/to/examples/plugins/ai.py"
"""
import os
import sys
import json
import asyncio
import platform
import threading
from collections import deque

# Models the picker offers, by friendly alias. The Agent SDK / `claude` CLI
# accept these aliases directly, so we pass the alias straight through.
MODELS = ["opus", "sonnet", "haiku", "fable"]


def _resolve(text):
    """Map a picker input — a number ('2') or an alias ('sonnet') — to a model
    alias. Empty/unknown falls back to opus."""
    t = (text or "").strip().lower()
    if t.isdigit() and 1 <= int(t) <= len(MODELS):
        return MODELS[int(t) - 1]
    if t in MODELS:
        return t
    return "opus"


# The active model alias; overridable at launch with JETEM_AI_MODEL, or at
# runtime via the Ctrl-A m picker.
_model = _resolve(os.environ.get("JETEM_AI_MODEL", "opus"))

SYSTEM = (
    "You are a terse assistant embedded in the jetem terminal, for a coding + "
    "SSH/sysadmin workflow. When shown a command, its output, and exit code, "
    "explain in a few short lines why it failed and how to fix it. Answer "
    "follow-up questions directly, with no preamble."
)

# How many recent commands to feed as context around a failure (the last one is
# the failing command itself; the rest give the session's arc).
CONTEXT_BLOCKS = 4

_out_lock = threading.Lock()
_state_lock = threading.Lock()
_last = None                          # most recent command_end params
_recent = deque(maxlen=CONTEXT_BLOCKS)  # rolling window of command_end params
_transcript = []                      # display lines for the panel
_busy = False
_mode = "chat"                        # "chat", "suggest", or "model"

# The single persistent Claude node (see Node). Created lazily; rebuilt on a
# model switch. Guarded by _node_lock.
_node = None
_node_lock = threading.Lock()


def send(obj):
    with _out_lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()


def notify(text):
    send({"jsonrpc": "2.0", "id": 1, "method": "host/notify", "params": {"text": text}})


def panel(title, body, interactive=True):
    send({"jsonrpc": "2.0", "id": 1, "method": "host/showPanel",
          "params": {"title": title, "body": body, "input": interactive}})


def close_panel():
    send({"jsonrpc": "2.0", "id": 1, "method": "host/closePanel", "params": {}})


def write_to_pane(text):
    send({"jsonrpc": "2.0", "id": 1, "method": "host/writeToFocusedPane", "params": {"text": text}})


def show_panel(thinking=False):
    body = "\n\n".join(_transcript)
    if thinking:
        body += "\n\n🤖 …"
    panel("🤖 AI  (type a follow-up, Enter to send)", body)


# --- the node: one persistent Claude session on an asyncio loop --------------

class Node:
    """A single long-lived `ClaudeSDKClient` (one `claude` subprocess) driven
    from a dedicated asyncio event loop on its own thread. The plugin's worker
    threads call the synchronous `ask()`, which marshals a coroutine onto that
    loop and blocks for the answer — so the async SDK and our sync stdin loop
    coexist. Costly startup is paid once (ahead of time via `warm()`)."""

    def __init__(self, system, model):
        self._system = system
        self._model = model
        self._client = None
        self._loop = asyncio.new_event_loop()
        # One query at a time: a single session can't service concurrent turns.
        self._lock = threading.Lock()
        threading.Thread(target=self._run_loop, daemon=True).start()

    def _run_loop(self):
        asyncio.set_event_loop(self._loop)
        self._loop.run_forever()

    def _submit(self, coro):
        """Run a coroutine on the node's loop from any thread; block for it."""
        return asyncio.run_coroutine_threadsafe(coro, self._loop).result()

    async def _ensure(self):
        if self._client is None:
            from claude_agent_sdk import ClaudeSDKClient, ClaudeAgentOptions
            opts = ClaudeAgentOptions(
                system_prompt=self._system,
                model=self._model,
                allowed_tools=[],          # text-only: no file/bash tools
                permission_mode="dontAsk",  # deny anything not pre-approved
            )
            self._client = ClaudeSDKClient(options=opts)
            await self._client.connect()

    def warm(self):
        """Connect now (pay the cold start off the hot path)."""
        with self._lock:
            self._submit(self._ensure())

    def ask(self, text):
        """Send one user turn; return Claude's text reply."""
        from claude_agent_sdk import AssistantMessage, TextBlock

        async def _ask():
            await self._ensure()
            await self._client.query(text)
            parts = []
            async for msg in self._client.receive_response():
                if isinstance(msg, AssistantMessage):
                    for block in msg.content:
                        if isinstance(block, TextBlock):
                            parts.append(block.text)
            return "".join(parts).strip()

        with self._lock:
            return self._submit(_ask())

    def close(self):
        async def _dc():
            if self._client is not None:
                await self._client.disconnect()
        try:
            self._submit(_dc())
        except Exception:
            pass
        self._loop.call_soon_threadsafe(self._loop.stop)


def sdk_available():
    try:
        import claude_agent_sdk  # noqa: F401
        return True
    except ImportError:
        return False


def ensure_node():
    """The single live node, created on first use."""
    global _node
    with _node_lock:
        if _node is None:
            _node = Node(SYSTEM, _model)
        return _node


def prewarm():
    """Pay the node's cold start in the background at load, so the first
    question is fast. No-op if the SDK isn't installed."""
    if not sdk_available():
        return
    try:
        ensure_node().warm()
    except Exception:
        pass  # a failed warm just means the first ask pays the cold start


def ask_node(text):
    """Synchronous ask against the single node, with a friendly error if the
    SDK is missing or the call fails."""
    if not sdk_available():
        # Deliberately not "pip install claude-agent-sdk": on a PEP 668 distro
        # that command fails, which is a dead end for the reader. Name the venv
        # recipe that actually works instead.
        return (
            "(the Claude Agent SDK isn't installed. Run:\n"
            "    uv venv ~/.config/jetem/venv\n"
            "    uv pip install --python ~/.config/jetem/venv/bin/python claude-agent-sdk\n"
            "(also the fix after a system Python upgrade), then point\n"
            "this plugin's plugins.toml command at "
            "~/.config/jetem/venv/bin/python — see the README.)"
        )
    try:
        return ensure_node().ask(text)
    except Exception as e:
        return f"(error: {str(e).splitlines()[0][:160]})"


# --- message building --------------------------------------------------------

def _system_line():
    """A one-line note on the shell + OS so fixes can be distro-specific."""
    shell = os.path.basename(os.environ.get("SHELL", "sh"))
    return f"{shell} on {platform.system()} {platform.release()}"


def build_explain_prompt(last, recent):
    """Assemble the explain message from the failing command block plus the
    prior few blocks (command + exit only) for session context. `recent` is the
    rolling window (oldest→newest, including `last`)."""
    lines = [f"System: {_system_line()}", ""]
    prior = [b for b in recent if b is not last][-(CONTEXT_BLOCKS - 1):]
    if prior:
        lines.append("Recent commands:")
        for b in prior:
            lines.append(f"$ {b.get('command', '?')}   (exit {b.get('exit_code')})")
        lines.append("")
    cmd = last.get("command", "?")
    code = last.get("exit_code")
    cwd = last.get("cwd") or "?"
    output = (last.get("output") or "")[-4000:]
    lines.append(f"Failing command:\n$ {cmd}   (exit {code}, cwd {cwd})")
    lines.append("")
    lines.append(f"Output:\n{output}")
    return "\n".join(lines)


def clean_command(text):
    """Strip markdown/prefixes so we paste a bare command line."""
    cmd = text.strip()
    if cmd.startswith("```"):
        cmd = cmd.strip("`")
        cmd = cmd.split("\n", 1)[-1] if "\n" in cmd else cmd
    for line in cmd.splitlines():
        line = line.strip()
        if line:
            return line[2:] if line.startswith("$ ") else line.lstrip("`").rstrip("`")
    return ""


# --- flows -------------------------------------------------------------------

def run_turn(text):
    """Answer one user turn (already-built prompt) and append it to the panel."""
    global _busy
    answer = ask_node(text)
    with _state_lock:
        _transcript.append("🤖 " + answer)
        _busy = False
    show_panel()


def start_explain(ctx):
    global _busy
    cmd = ctx.get("command", "?")
    code = ctx.get("exit_code")
    with _state_lock:
        prompt = build_explain_prompt(ctx, list(_recent))
        _transcript[:] = [f"▸ explain: {cmd}  (exit {code})"]
        _busy = True
    show_panel(thinking=True)
    threading.Thread(target=run_turn, args=(prompt,), daemon=True).start()


def start_followup(text):
    global _busy
    with _state_lock:
        if _busy:
            return
        _transcript.append("you: " + text)
        _busy = True
    show_panel(thinking=True)
    threading.Thread(target=run_turn, args=(text,), daemon=True).start()


def start_suggest():
    global _mode
    _mode = "suggest"
    panel("💡 Suggest a command", "Describe what you want to do, then press Enter.", interactive=True)


def suggest_worker(request):
    """Translate NL -> command, paste it at the prompt, close the panel. Steered
    per-message (strict output) since the single node has a general prompt."""
    global _mode
    panel("💡 Suggest a command", f"request: {request}\n\n🤖 finding a command…", interactive=False)
    prompt = (
        f"Translate this request into a single shell command for {_system_line()}. "
        "Output ONLY the command line — no explanation, no markdown, no backticks, "
        f"no leading $.\n\nRequest: {request}"
    )
    raw = ask_node(prompt)
    cmd = clean_command(raw)
    _mode = "chat"
    if cmd and not raw.startswith("("):
        write_to_pane(cmd)  # inserted at the prompt, not run
    close_panel()


def start_model_picker():
    global _mode
    _mode = "model"
    lines = ["Pick a model (number or name, Enter):", ""]
    for i, alias in enumerate(MODELS, 1):
        mark = "  (current)" if alias == _model else ""
        lines.append(f" {i}  {alias}{mark}")
    panel("🤖 Pick a model", "\n".join(lines), interactive=True)


def pick_model(text):
    """Switch the active model: rebuild the single node with the new model and
    re-warm it in the background."""
    global _model, _mode, _node
    _model = _resolve(text)
    with _node_lock:
        old, _node = _node, None
    if old is not None:
        threading.Thread(target=old.close, daemon=True).start()
    threading.Thread(target=prewarm, daemon=True).start()
    _mode = "chat"
    notify(f"model: {_model}")
    close_panel()


# --- protocol ---------------------------------------------------------------

def handle(msg):
    global _last
    method = msg.get("method")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": msg.get("id"),
            "result": {
                "name": "ai",
                "protocolVersion": 1,
                "commands": [
                    {"id": "ai.explain", "title": "Explain last command"},
                    {"id": "ai.suggest", "title": "Suggest a command"},
                    {"id": "ai.model", "title": "Choose AI model"},
                ],
                "keybindings": [
                    {"keys": "prefix i", "command": "ai.explain"},
                    {"keys": "prefix c", "command": "ai.suggest"},
                    {"keys": "prefix m", "command": "ai.model"},
                ],
                "events": ["command_end"],
            },
        })
        # Pay the node's cold start now, so the first question is fast.
        threading.Thread(target=prewarm, daemon=True).start()
    elif method == "event/command_end":
        params = msg.get("params", {})
        with _state_lock:
            _last = params
            _recent.append(params)  # rolling window for failure context
    elif method == "event/panelInput":
        text = msg.get("params", {}).get("text", "").strip()
        if not text:
            return
        if _mode == "suggest":
            threading.Thread(target=suggest_worker, args=(text,), daemon=True).start()
        elif _mode == "model":
            pick_model(text)
        else:
            start_followup(text)
    elif method == "command/invoke":
        cmd = msg.get("params", {}).get("command")
        if cmd == "ai.explain":
            if not _last:
                notify("nothing to explain yet")
            else:
                start_explain(_last)
        elif cmd == "ai.suggest":
            start_suggest()
        elif cmd == "ai.model":
            start_model_picker()


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        handle(msg)


if __name__ == "__main__":
    main()
