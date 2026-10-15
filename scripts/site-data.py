"""Starfruit's files for the Fruit Basket site (projects.ethanaldrich.net/site/fruit-basket/starfruit/).

usage: python scripts/site-data.py [--out target/site/starfruit] [--no-build] [--compat-only]
       python scripts/site-data.py --self-test

Writes, like Fig's:
- starfruit-win-x64-nightly.zip    the player built from HEAD with `--profile dist` and the PGO profile
                                   (into target/pgo, as release.yml and bench-m8.sh), packaged as
                                   release.yml packages Windows (starfruit-<commit>-windows-x64/)
- starfruit-win-x64-nightly.zip.sha256   `sha256sum --text` format
- NIGHTLY                          build (commit), date (UTC), platform, asset
- compat.txt                       title<TAB>serial<TAB>status<TAB>notes for the launcher

It never touches the site repo or deploys: copy the files into site/fruit-basket/starfruit/ (or
hand the zip to the site's publish-build.sh), then build, sign and deploy there.

compat.txt. Each [[title]] of tests/compat.toml has its status and note in STATUS below; a new
entry without one is an error, so every row is a decision. Entries for the same game and release
are one row, at the best status any of them reached, with the notes of every entry at that
status joined in file order. The title is the launcher's display_title of the cartridge file's
name; the serial is the header's four-character game code, pinned in compat.toml (`code`), so no
cartridge is needed. The status words are the launcher's: playable, in-game, menus, boots,
nothing. Nothing here is playable: no game has been finished on Starfruit.
"""
import argparse, datetime, hashlib, os, re, subprocess, sys, tomllib, zipfile

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RANK = {"nothing": 0, "boots": 1, "menus": 2, "in-game": 3, "playable": 4}
PACKAGE_FILES = ["README.md", "LICENSE", "QUICKSTART.md", "CHANGELOG.md"]

# compat.toml entry -> (status, note). Notes describe the furthest reviewed checkpoint.
STATUS = {
    "sm64": ("in-game", "file A through the intro; Mario runs and jumps on the castle grounds; the EEPROM save survives a restart"),
    "oot": ("in-game", "a new file (SRAM written), the opening, and Link in his house in Kokiri Forest"),
    "mk64": ("in-game", "a four-player race in split screen, with Controller Paks"),
    "ge": ("in-game", "the Dam on Agent: the intro cinematic, then the PPK and ammo counter, walking and strafing"),
    "sf64": ("in-game", "Corneria: flying, firing and bombs; the Rumble Pak runs"),
    "pm": ("in-game", "a new file (FlashRAM written) and the prologue, to the castle party"),
}


def display_title(file_name):
    """The launcher's display_title (fruitBasketLauncer/src/library.rs)."""
    stem = os.path.splitext(os.path.basename(file_name))[0]
    out, depth = [], 0
    for c in stem:
        if c in "([":
            depth += 1
        elif c in ")]":
            depth = max(depth - 1, 0)
        elif depth == 0:
            out.append(c)
    parts = []
    for p in "".join(out).split(" - "):
        p = " ".join(p.split())
        head, sep, art = p.rpartition(", ")
        parts.append(f"{art} {head}" if sep and art in ("The", "A", "An") else p)
    return ": ".join(parts)


def region(file_name):
    """The release: the file name's first parenthesis, "USA" or "Europe"."""
    m = re.search(r"\(([^)]*)\)", os.path.basename(file_name))
    return m[1] if m else ""


def norm(title):
    return "".join(c.lower() for c in title if c.isascii() and c.isalnum())


def compat_rows(titles=None, status=STATUS):
    if titles is None:
        with open(os.path.join(root, "tests", "compat.toml"), "rb") as f:
            titles = tomllib.load(f)["title"]
    missing = [t["name"] for t in titles if t["name"] not in status]
    if missing:
        sys.exit(f"no STATUS entry for {', '.join(missing)}: add one in scripts/site-data.py")
    best, codes = {}, {}
    for t in titles:
        st, note = status[t["name"]]
        title = display_title(t["rom"])
        key = (norm(title), region(t["rom"]))
        codes.setdefault(key, t.get("code", ""))
        if key not in best or RANK[st] > RANK[best[key][1]]:
            best[key] = (title, st, [note])
        elif RANK[st] == RANK[best[key][1]] and note not in best[key][2]:
            best[key][2].append(note)
    rows = [(title, codes[k], st, "; ".join(notes)) for k, (title, st, notes) in best.items()]
    return sorted(rows, key=lambda r: (-RANK[r[2]], r[0].lower()))


def self_test():
    """The merge rules, and that a title without a STATUS row is an error."""
    rom = "Game, The (USA).z64"
    titles = [
        {"name": "a", "rom": rom, "code": "NGTE"},
        {"name": "b", "rom": rom, "code": "NGTE"},
        {"name": "c", "rom": "Game, The (USA) (Rev 1).z64", "code": "NGTE"},
    ]
    status = {"a": ("menus", "menu"), "b": ("in-game", "level 1"), "c": ("in-game", "level 2")}
    got = compat_rows(titles, status)
    assert got == [("The Game", "NGTE", "in-game", "level 1; level 2")], got
    eu = compat_rows(titles + [{"name": "e", "rom": "Game, The (Europe).z64", "code": "NGTP"}], status | {"e": ("menus", "PAL")})
    assert eu == got + [("The Game", "NGTP", "menus", "PAL")], eu
    assert display_title("Legend of Zelda, The - Ocarina of Time (USA) (Rev 2).z64") == "The Legend of Zelda: Ocarina of Time"
    try:
        compat_rows(titles + [{"name": "d", "rom": rom}], status)
    except SystemExit as e:
        assert "no STATUS entry for d" in str(e)
    else:
        raise AssertionError("a title without STATUS must be an error")
    compat_rows()  # every real compat.toml title has its row
    print("site-data self-test: ok")


def git(*args):
    return subprocess.run(["git", *args], cwd=root, check=True, capture_output=True, text=True).stdout.strip()


def pgo_flag():
    """scripts/pgo-flags.sh's flag, worked out here (a `bash` on Windows may be WSL's): the
    committed profile, refused under another LLVM major, as release.yml builds the player."""
    llvm = os.path.join(root, "pgo", "LLVM")
    prof = os.path.join(root, "pgo", "starfruit.profdata")
    if not (os.path.exists(llvm) and os.path.exists(prof)):
        sys.exit("site-data: no profile in pgo/ (run scripts/pgo-train.sh)")
    want = open(llvm, encoding="utf-8").read().strip()
    m = re.search(r"^LLVM version: (\S+)", subprocess.run(["rustc", "-vV"], capture_output=True, text=True, check=True).stdout, re.M)
    have = m.group(1) if m else "unknown"
    if have.split(".")[0] != want.split(".")[0]:
        sys.exit(f"site-data: the profile was trained under LLVM {want}, the toolchain is LLVM {have}: run scripts/pgo-train.sh again")
    return "-Cprofile-use=" + prof.replace("\\", "/")


def build_zip(out, commit, build):
    target = os.path.join(root, "target", "pgo")
    if build:
        env = dict(os.environ, RUSTFLAGS=(os.environ.get("RUSTFLAGS", "") + " " + pgo_flag()).strip())
        subprocess.run(["cargo", "build", "--profile", "dist", "-p", "starfruit-frontend", "--target-dir", target], cwd=root, check=True, env=env)
    exe = os.path.join(target, "dist", "starfruit.exe")
    if not os.path.exists(exe):
        sys.exit(f"no {exe}: run without --no-build")
    pkg = f"starfruit-{commit}-windows-x64"
    asset = os.path.join(out, "starfruit-win-x64-nightly.zip")
    with zipfile.ZipFile(asset, "w", zipfile.ZIP_DEFLATED) as z:
        for f in PACKAGE_FILES:
            z.write(os.path.join(root, f), f"{pkg}/{f}")
        z.write(exe, f"{pkg}/starfruit.exe")
    digest = hashlib.sha256(open(asset, "rb").read()).hexdigest()
    name = os.path.basename(asset)
    with open(asset + ".sha256", "w", newline="\n") as f:
        f.write(f"{digest}  {name}\n")
    date = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")
    with open(os.path.join(out, "NIGHTLY"), "w", newline="\n") as f:
        f.write(f"build\t{commit}\ndate\t{date}\nplatform\twindows-x64\nasset\t{name}\n")
    return name, digest


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--out", default=os.path.join(root, "target", "site", "starfruit"))
    ap.add_argument("--no-build", action="store_true", help="package the existing target/dist/starfruit.exe")
    ap.add_argument("--compat-only", action="store_true", help="write compat.txt only")
    ap.add_argument("--self-test", action="store_true", help="check the compat.txt rules, write nothing")
    a = ap.parse_args()
    if a.self_test:
        return self_test()
    os.makedirs(a.out, exist_ok=True)
    rows = compat_rows()
    with open(os.path.join(a.out, "compat.txt"), "w", encoding="utf-8", newline="\n") as f:
        f.write("title\tserial\tstatus\tnotes\n")
        for title, code, status, note in rows:
            f.write(f"{title}\t{code}\t{status}\t{note}\n")
    counts = {s: sum(r[2] == s for r in rows) for s in RANK}
    print(f"compat.txt: {len(rows)} titles " + ", ".join(f"{s} {n}" for s, n in counts.items() if n))
    if a.compat_only:
        return
    if git("status", "--porcelain", "--untracked-files=no"):
        print("warning: the working tree has changes; the nightly is not exactly HEAD", file=sys.stderr)
    commit = git("rev-parse", "--short=7", "HEAD")
    name, digest = build_zip(a.out, commit, not a.no_build)
    print(f"{name}: build {commit}, sha256 {digest}")
    print(f"written to {a.out}")


if __name__ == "__main__":
    main()
