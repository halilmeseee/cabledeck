"""Report an issue: `cabledeck-host diag` + the end of the host log, without personal data, and the
GitHub "new issue" address with a short summary. Same rules as gui/IssueReport.cs."""

import re
import time
from urllib.parse import quote

NEW_ISSUE_URL = "https://github.com/halilmeseee/cabledeck/issues/new"
LOG_LINES = 60
MAX_URL_LENGTH = 1900
PASTE_HINT = "Teşhis logları panonuza kopyalandı, lütfen aşağıya Ctrl+V ile yapıştırın."

_HOME = re.compile(r"(/(?:home|media|run/media)/)([^/\s\"':;,]+)")
_MAIL = re.compile(r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+")


def _word(text, word, replacement):
    """Only where it stands alone, not inside a longer word (an account name in a URL)."""
    return re.sub(rf"(?<!\w){re.escape(word)}(?!\w)", lambda _: replacement, text, flags=re.IGNORECASE)


def mask(text, user="", host="", names=(), serials=()):
    for s in serials:
        if len(s) >= 6:
            text = _word(text, s, "<SERIAL>")
    text = _HOME.sub(r"\1<USER>", text)
    text = _MAIL.sub("<MAIL>", text)
    if len(host) >= 2:
        text = _word(text, host, "<HOST>")
    for name in (user, *names):
        if len(name.strip()) >= 3:
            text = _word(text, name.strip(), "<USER>")
    return text


def build(version, system, diag, log):
    return (
        "### CableDeck teşhis raporu\n"
        f"- Sürüm: CableDeck v{version}\n- Sistem: {system}\n- Zaman: {time.strftime('%Y-%m-%d %H:%M:%S %z')}\n\n"
        f"#### cabledeck-host diag\n```\n{diag}\n```\n\n"
        f"#### Son {LOG_LINES} log satırı\n```\n{log}\n```\n"
    )


def summary(diag):
    keep, findings = [], False
    for line in map(str.strip, diag.splitlines()):
        if line.startswith("[SORUN TESPİTİ]"):
            findings = True
        elif line and (findings or line.startswith(("Masaüstü", "Host", "Bağlantı", "Video", "Kodlayan"))):
            keep.append(re.sub(r"\s{2,}", ": ", line))
    return keep


def title(version, lines):
    cause = next((l[6:].strip() for l in lines if l.startswith("SORUN:")), "Sorun bildirimi")
    text = f"[v{version}] {cause}"
    return text if len(text) <= 120 else text[:117] + "..."


def issue_url(heading, version, system, lines):
    """Summary lines are left out from the end until the address is short enough."""
    lines = list(lines)
    while True:
        body = f"**Sorunu kısaca anlatın:**\n\n\n**Sistem özeti** (CableDeck v{version}, {system})\n"
        if lines:
            body += "```\n" + "\n".join(lines) + "\n```\n"
        body += f"\n---\n{PASTE_HINT}\n\n"
        url = f"{NEW_ISSUE_URL}?title={quote(heading, safe='')}&body={quote(body, safe='')}"
        if len(url) <= MAX_URL_LENGTH or not lines:
            return url
        lines.pop()
