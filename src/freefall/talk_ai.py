"""Which AI `freefall talk` can use: is it ready, which models it has, signing in.

The program that starts `freefall talk` keeps the user's choice and the key. It
hands a key over in FREEFALL_TALK_KEY, never on the command line, where every
other program could read it. Nothing here prints a key or an account name.
"""

from __future__ import annotations

import asyncio
import json
import os
import shutil
import subprocess
from contextlib import suppress
from pathlib import Path

import httpx

from .config import DEFAULT_KEY_ENVS, load_config

KEY_ENV = "FREEFALL_TALK_KEY"
CLAUDE, CHATGPT = "claude", "chatgpt"
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
SIGN_IN_S = 300  # somebody has to find their password
# Not every model a maker lists can look at a screen and answer in words.
NOT_FOR_THIS = ("audio", "realtime", "transcribe", "tts", "image", "search", "embedding", "moderation", "instruct")
CLAUDE_KEYS = ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN")


class NotReady(Exception):
    """`why` is a code the caller words for its user."""

    def __init__(self, why: str):
        super().__init__(why)
        self.why = why


def take_key() -> str:
    """The key this was started with. Out of the environment, so that only the
    program it is for gets it."""
    return os.environ.pop(KEY_ENV, "").strip()


def use_key(ai: str, key: str, address: str = "") -> None:
    """For the brain, which looks for keys and addresses in the environment."""
    vendor = ai.split(":", 1)[0]
    if key:
        os.environ[DEFAULT_KEY_ENVS.get(vendor, DEFAULT_KEY_ENVS["openai-compatible"])[0]] = key
    if address:
        os.environ[f"FREEFALL_{vendor.upper().replace('-', '_')}_BASE_URL"] = address


def claude_env(access: str, key: str) -> dict[str, str]:
    """Claude Code prefers a key it finds to the plan it is signed in with, so
    the plan means: without one."""
    env = dict(os.environ)
    if access in ("plan", "key"):
        for name in CLAUDE_KEYS:
            env.pop(name, None)
    if access == "key":
        env["ANTHROPIC_API_KEY"] = key
    return env


def codex_exe() -> str | None:
    from .providers import chatgpt

    return chatgpt.find_codex(load_config())


# ------------------------------------------------------------------- the models
def listed(vendor: str, key: str, transport: httpx.BaseTransport | None = None) -> list[dict]:
    """The models a maker or a server says it has for this key."""
    cfg = load_config()
    try:
        base = cfg.base_url(vendor)
    except ValueError as exc:
        raise NotReady("open-address" if "cleartext" in str(exc) else "bad-address") from None
    if not base:
        raise NotReady("bad-ai")
    key = key or cfg.api_key(vendor if vendor in cfg.key_envs else "openai-compatible") or ""
    if vendor == "anthropic":
        headers = {"x-api-key": key, "anthropic-version": "2023-06-01"}
    elif vendor == "gemini":
        headers = {"x-goog-api-key": key}
    else:
        headers = {"Authorization": f"Bearer {key}"} if key else {}
    # OpenRouter's list is public; its own page about the key is not.
    pages = [f"{base}/key"] if vendor == "openrouter" else []
    with httpx.Client(timeout=15, transport=transport) as client:
        for url in [*pages, f"{base}/models"]:
            try:
                r = client.get(url, headers=headers, params={"pageSize": 1000} if vendor == "gemini" else None)
            except httpx.HTTPError:
                raise NotReady("unreachable") from None
            if r.status_code in (401, 403) or vendor == "gemini" and r.status_code == 400:
                raise NotReady("bad-key")
            if not r.is_success:
                raise NotReady("unreachable")
    try:
        body = r.json()
        rows = body["models"] if vendor == "gemini" else body["data"]
    except (ValueError, KeyError, TypeError):
        raise NotReady("unreachable") from None
    out = []
    for row in rows if isinstance(rows, list) else []:
        if not isinstance(row, dict):
            continue
        if vendor == "gemini" and "generateContent" not in (row.get("supportedGenerationMethods") or []):
            continue
        name = str(row.get("id") or row.get("name") or "").removeprefix("models/")
        if not name or any(x in name.lower() for x in NOT_FOR_THIS):
            continue
        if vendor == "openai" and not name.startswith(("gpt-", "o")):
            continue
        shown = row.get("display_name") or row.get("displayName") or row.get("name") or name
        out.append(dict(id=name, name=str(shown).removeprefix("models/")[:80]))
    return out


async def plan_models() -> list[dict]:
    """The models of the ChatGPT plan, asked of the Codex CLI that is signed in."""
    from .providers import chatgpt

    codex = codex_exe()
    if not codex:
        raise NotReady("no-codex")
    argv = await asyncio.to_thread(chatgpt.launch_argv, codex)
    client = await chatgpt.shared_client(argv, None)
    try:
        if not client.account:
            raise NotReady("codex-signed-out")
        rows = (await client.request("model/list", {"limit": 100}, timeout=20)).get("data") or []
    finally:
        await client.close()
    return [
        dict(
            id=str(m["model"]),
            name=str(m.get("displayName") or m["model"])[:80],
            about=str(m.get("description") or "")[:200],
            efforts=[str(e.get("reasoningEffort")) for e in m.get("supportedReasoningEfforts") or []],
            effort=str(m.get("defaultReasoningEffort") or ""),
        )
        for m in rows
        if m.get("model") and not m.get("hidden") and "image" in (m.get("inputModalities") or ["image"])
    ]


def models(ai: str, access: str = "", key: str = "", address: str = "") -> dict:
    vendor = ai.split(":", 1)[0]
    try:
        if vendor == CHATGPT and access != "key":
            from .providers.base import ProviderError

            try:
                found = asyncio.run(plan_models())
            except ProviderError:
                raise NotReady("codex-unknown") from None
        else:
            vendor = {CHATGPT: "openai", CLAUDE: "anthropic"}.get(vendor, vendor)
            use_key(vendor, key, address)
            found = listed(vendor, key)
    except NotReady as exc:
        return dict(ok=False, why=exc.why)
    return dict(ok=True, models=found[:1000])


# -------------------------------------------------------------------- is it ready
def check_claude(access: str = "", key: str = "") -> dict:
    exe = shutil.which("claude")
    if not exe:
        return dict(ok=False, why="no-claude")
    if access == "key":
        if not key:
            return dict(ok=False, why="no-key")
        try:
            listed("anthropic", key)
        except NotReady as exc:
            return dict(ok=False, why=exc.why)
        return dict(ok=True, plan="")
    try:
        env = claude_env(access, "")
        r = subprocess.run([exe, "auth", "status"], capture_output=True, timeout=20, creationflags=NO_WINDOW, env=env)
        status = json.loads(r.stdout)
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return dict(ok=False, why="claude-unknown")
    if not status.get("loggedIn"):
        return dict(ok=False, why="claude-signed-out")
    return dict(ok=True, plan=str(status.get("subscriptionType") or ""))


def check_chatgpt() -> dict:
    from .providers import chatgpt

    codex = codex_exe()
    if not codex:
        return dict(ok=False, why="no-codex")
    state = chatgpt.login_status(codex)
    return dict(ok=True, plan="") if state == "chatgpt" else dict(ok=False, why="codex-" + state)


def check_other(ai: str, access: str = "", key: str = "", address: str = "") -> dict:
    """An AI by maker and model. With `access` "key" its maker is asked whether
    the key is good and the model is there; otherwise only what is set here counts."""
    from .cli import _vendor_has_key
    from .providers import get_provider

    vendor, _, model = ai.partition(":")
    if access == "key":
        use_key(ai, key, address)
    cfg = load_config()
    try:
        if not _vendor_has_key(cfg, ai):
            return dict(ok=False, why="no-key")
        if access == "key":
            found = listed(vendor, key)
            if found and model not in {m["id"] for m in found} | {m["id"].removesuffix(":latest") for m in found}:
                return dict(ok=False, why="no-model")
        get_provider(ai, cfg)
    except NotReady as exc:
        return dict(ok=False, why=exc.why)
    except Exception:  # an unknown vendor, a spec without a model
        return dict(ok=False, why="bad-ai")
    return dict(ok=True, plan="")


# --------------------------------------------------------------------- signing in
def sign_in(ai: str) -> dict:
    """Opens the maker's own sign-in page in the browser, through its own program,
    and waits for it. Freefall sees neither the password nor what comes back."""
    from .providers import chatgpt

    if ai in (CLAUDE, CHATGPT):
        now = check_claude("plan") if ai == CLAUDE else check_chatgpt()
        if now["ok"]:
            return now
    if ai == CLAUDE:
        exe = shutil.which("claude")
        if not exe:
            return dict(ok=False, why="no-claude")
        argv, env = [exe, "auth", "login"], claude_env("plan", "")
    elif ai == CHATGPT:
        exe = codex_exe()
        if not exe:
            return dict(ok=False, why="no-codex")
        argv, env = [exe, "login"], chatgpt.child_env(exe)
    else:
        return dict(ok=False, why="bad-ai")
    with suppress(OSError, subprocess.TimeoutExpired):
        subprocess.run(
            argv,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=SIGN_IN_S,
            env=env,
            cwd=str(Path.home()),
            creationflags=NO_WINDOW,
        )
    return check_claude("plan") if ai == CLAUDE else check_chatgpt()
