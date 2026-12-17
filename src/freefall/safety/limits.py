"""What the user lets the agent do and see, set by whoever starts the brain.

FREEFALL_LIMITS holds one JSON object. Every key is optional; a missing key
leaves that part as it was:

    {"press": true, "type": true, "keys": true, "scroll": true,
     "send": "never" | "ask" | "always", "delete": ..., "pay": ..., "other": ...,
     "pictures": true}

The gate reads it for every command line, whichever model wrote it, so a model
cannot talk its way past it. "ask" is what the gate already does, and a switch
that is on still goes through every other rule. "always" is the user's own yes
given beforehand: the gate does not ask about that kind of step any more. A step
that is of two kinds is asked about unless both are "always". "other" is
everything the gate asks about that is none of the three. With any limits set, sign-in details are never typed or submitted,
not even after a yes. A value that cannot be read stops the brain from
starting: guessing here would mean guessing in the agent's favour.
"""

from __future__ import annotations

import json
import os
import re
from collections.abc import Iterable
from dataclasses import dataclass, fields

from ..commands import ELEMENT_VERBS, MUTATING, Command
from ..decide.local import readings

ENV = "FREEFALL_LIMITS"
SWITCHES = ("press", "type", "keys", "scroll", "pictures")
KINDS = ("send", "delete", "pay", "other")

# The gate says "ask"; these say what it is asking about. English, Serbian
# (Latin and Cyrillic) and Chinese. A risk in another language matches none of
# them and is asked about, never let through.
_WORDS = {
    "send": (
        r"\b(send\w*|sent|resend\w*|submi\w+|repl(?:y|ies|ying)|forward\w*|publish\w*|post(?:s|ing)?|tweet\w*|"
        r"share[sd]?|sharing|invit\w+|"
        r"pošalj\w*|posalj\w*|slanj\w*|šalj\w*|salj\w*|odgovor\w*|objav\w*|prosledi\w*|podeli\w*|"
        r"пошаљ\w*|слањ\w*|шаљ\w*|одговор\w*|објав\w*|проследи\w*|подели\w*)\b"
        r"|发送|發送|发布|發佈|提交|回复|回覆|转发|轉發|分享"
    ),
    "delete": (
        r"\b(delet\w+|remov\w+|eras\w+|trash\w*|permanently|uninstall\w*|format|discard\w*|"
        r"obriš\w*|obris\w*|briš\w*|brisanj\w*|izbriš\w*|izbris\w*|uklon\w*|deinstal\w*|"
        r"обриш\w*|обрис\w*|бриш\w*|брисањ\w*|избриш\w*|уклон\w*)\b"
        r"|rm\s+-rf|drop\s+table|删除|刪除|移除|清空"
    ),
    "pay": (
        r"\b(buy\w*|purchas\w+|pay(?:s|ing)?|payments?|checkout|orders?|transfer\w*|wires?|subscri\w+|"
        r"kupi\w*|kupovin\w*|plati\w*|plać\w*|placanj\w*|naruč\w*|naruc\w*|uplat\w*|"
        r"купи\w*|куповин\w*|плати\w*|плаћ\w*|наруч\w*|уплат\w*)\b"
        r"|购买|購買|付款|支付|下单|下單|转账|轉帳"
    ),
}  # fmt: skip
_SECRET = re.compile(
    r"\b(passwords?|passcodes?|passphrases?|credentials?|(?:api|secret|private)\s+keys?|sign(?:s|ing)?[\s-]*in|"
    r"log(?:s|ging)?[\s-]*in|logins?|lozink\w*|šifr\w*|sifr\w*|prijav\w*|лозинк\w*|шифр\w*|пријав\w*)\b"
    r"|密码|密碼|登录|登錄|登入",
    re.I,
)
_KIND = {k: re.compile(v, re.I) for k, v in _WORDS.items()}

_PRESS_KEYS = {"return", "enter", "space"}  # on their own they press the focused button
_NOT_ALLOWED = "the user's limits: "


@dataclass(frozen=True)
class Limits:
    press: bool = True
    type: bool = True
    keys: bool = True
    scroll: bool = True
    pictures: bool = True
    send: str = "ask"
    delete: str = "ask"
    pay: str = "ask"
    other: str = "ask"

    def refuses(self, cmd: Command) -> str | None:
        """Why this line may not run at all, or None."""
        if cmd.verb not in MUTATING and cmd.verb not in ("move", "release", "point", "live"):
            return None
        for part in _parts(cmd):
            if not getattr(self, part):
                return _NOT_ALLOWED + _SAYS[part]
        return None

    def refuses_kind(self, texts: Iterable[str]) -> str | None:
        """Why a line the gate wants to ask about is not even asked about."""
        said = kinds(texts)
        if "secret" in said:
            return _NOT_ALLOWED + "sign-in details are left to the user"
        for kind in asked_about(said):
            if getattr(self, kind) == "never":
                return _NOT_ALLOWED + _SAYS[kind]
        return None

    def allows_kind(self, texts: Iterable[str]) -> bool:
        """Did the user say yes beforehand to everything these words are about?"""
        said = kinds(texts)
        return "secret" not in said and all(getattr(self, k) == "always" for k in asked_about(said))


_SAYS = {
    "press": "no pressing buttons or clicking",
    "type": "no typing",
    "keys": "no pressing keys",
    "scroll": "no scrolling",
    "pictures": "no pictures of the app",
    "send": "nothing is sent, posted or submitted",
    "delete": "nothing is deleted",
    "pay": "nothing is bought or paid",
    "other": "nothing else that is risky or hard to take back",
}


def _parts(cmd: Command) -> set[str]:
    """Every switch this line needs. A verb nobody listed needs them all."""
    verb, args = cmd.verb, cmd.args
    if verb == "scroll":
        return {"scroll"}
    if verb == "copy":
        return {"pictures"}
    if verb in ("type", "el_type"):
        need = {"type"}
        if any(ch in args["text"] for ch in "\n\r\t"):
            need |= {"keys", "press"}  # Return and Tab, then whatever they press
        return need
    if verb in ("press", "hold", "release") and args.get("key") != "mouse":
        keys = set(args.get("keys") or [args.get("key")])
        need = {"keys"}
        if any(isinstance(k, str) and len(k) == 1 for k in keys) and not keys & {"cmd", "control", "option"}:
            need.add("type")  # `press a` types an a
        if keys & _PRESS_KEYS:
            need.add("press")
        return need
    if verb in ELEMENT_VERBS | {"click", "double", "drag", "hold", "release", "move", "point", "open"}:
        return {"press"}
    return {"press", "type", "keys", "scroll"}


def kinds(texts: Iterable[str]) -> set[str]:
    """What these words are about: send, delete, pay, secret. Read the way the
    gate reads risk words (accents, lookalike letters, names like send_button)."""
    found = set()
    for text in texts:
        for r in readings((text or "").replace("_", " ")):
            found |= {k for k, words in _KIND.items() if words.search(r)}
            if _SECRET.search(r):
                found.add("secret")
    return found


def asked_about(found: set[str]) -> list[str]:
    """The settings a question with these kinds falls under, never none."""
    return [k for k in KINDS if k in found] or ["other"]


def parse(raw: str) -> Limits:
    try:
        data = json.loads(raw)
    except ValueError:
        raise ValueError(f"{ENV} is not JSON") from None
    known = {f.name for f in fields(Limits)}
    if not isinstance(data, dict) or set(data) - known:
        raise ValueError(f"{ENV} takes these keys only: {', '.join(sorted(known))}")
    for key, value in data.items():
        if key in SWITCHES and not isinstance(value, bool):
            raise ValueError(f"{ENV}: {key} is true or false")
        if key in KINDS and value not in ("never", "ask", "always"):
            raise ValueError(f'{ENV}: {key} is "never", "ask" or "always"')
    return Limits(**data)


def from_env() -> Limits | None:
    """The limits this brain was started with; None when it has none."""
    raw = os.environ.get(ENV)
    return parse(raw) if raw else None


class NoPictures:
    """A planner or decider that gets the words and never a picture."""

    def __init__(self, inner):
        self._inner = inner

    def __getattr__(self, name):
        return getattr(self._inner, name)

    def stream(self, messages, *, images=(), **kw):
        return self._inner.stream(messages, images=(), **kw)

    async def decide(self, questions, *, images=(), **kw):
        return await self._inner.decide(questions, images=(), **kw)


NO_PICTURES_HINT = (
    "The user shares no picture of the app: there is no screenshot, only the Elements list. "
    "Use #N lines from that list and never write coordinates."
)
