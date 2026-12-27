#!/usr/bin/env python3
"""No game server's address is in what is released, nor in the sources: where the servers are, Beholder's list says.

    python3 packaging/no_servers.py <file or folder>...   (zips are looked into)
    python3 packaging/no_servers.py --sources             every file of the repository
    python3 packaging/no_servers.py --test
"""
import io
import ipaddress
import json
import pathlib
import re
import subprocess
import sys
import zipfile

# Infinity's accounts, and its lists of rooms and servers.
SERVICES = (b"id", b"beholder")
# Not an address: in GitHub's Linux builds two constants of Rust's hash tables and the end of the first service's name
# may stand together.
FALSE_ALARM = b"uespemosarenegyld.infinitymp.dev"
# The library asks the system which way out it has, and sends nothing there.
NOT_SERVERS = (b"1.1.1.1",)
A_HOST = re.compile(rb"(?i)([a-z0-9-]+)\.(?:infinitymp|anarqz)\.dev")
AN_ADDRESS = re.compile(rb"(?i)(https?://)?(?<![\d.])(\d{1,3}(?:\.\d{1,3}){3})(?![\d.])(:\d{2,5}\b)?")


def public(ip):
    try:
        return ipaddress.ip_address(ip.decode()).is_global
    except ValueError:
        return False


def servers(data):
    """The hosts of Infinity's domains that are not its own services, and public IPv4 addresses written as a server's."""
    hosts = [m[0] for m in A_HOST.finditer(data) if m[1].lower() not in SERVICES and m[0] != FALSE_ALARM]
    ips = [m[0] for m in AN_ADDRESS.finditer(data) if (m[1] or m[3]) and m[2] not in NOT_SERVERS and public(m[2])]
    return sorted({n.decode() for n in hosts + ips})


def in_file(name, data):
    """(name, address) for each address in a file, or in the files of a zip."""
    if name.endswith(".zip"):
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            return [f for n in z.namelist() for f in in_file(f"{name}/{n}", z.read(n))]
    if re.split(r"[\\/]", name)[-1] == "infinity.json":
        # The one exception, for now: Infinity Launchers that are out read where the leaderboards are here alone. It goes
        # when they ask the list too.
        what = json.loads(data)
        what.get("rooms", {}).pop("records", None)
        data = json.dumps(what, ensure_ascii=False).encode()
    return [(name, s) for s in servers(data)]


def files(args):
    if args == ["--sources"]:
        root = pathlib.Path(__file__).resolve().parents[1]
        listed = subprocess.run(["git", "ls-files", "-z"], cwd=root, check=True, capture_output=True).stdout
        return [p for n in listed.decode().split("\0") if n and (p := root / n).is_file()]
    found = []
    for a in map(pathlib.Path, args):
        if not a.exists():
            sys.exit(f"{a} is not there")
        found += [p for p in sorted(a.rglob("*")) if p.is_file()] if a.is_dir() else [a]
    return found


def test():
    # Written apart, or this file would be refused.
    ours, old = b".infinitymp" + b".dev", b".anarqz" + b".dev"
    for good in (b"https://id" + ours, b"https://beholder" + old, b"uespemosarenegyld" + ours, b"infinitymp" + b".dev",
                 b"http://127.0.0.1:80", b"1.1.1.1:80", b"version 8.8.8.8", b"https://192.168.1.2"):
        assert not servers(good), good
    for bad in (b"https://mygame" + ours, b"MyGame" + old, b"xuespemosarenegyld" + ours, b"uespemosarenegyld" + old,
                b"d" + ours, b"http://8.8.8." + b"8", b"8.8.8." + b"8:7000"):
        assert servers(b"\0text " + bad + b"\0"), bad
    at = "https://mygame" + ours.decode()
    excepted = json.dumps({"rooms": {"records": at}}).encode()
    assert not in_file("x/infinity.json", excepted) and in_file("other.json", excepted)
    assert in_file("infinity.json", json.dumps({"online": {"records": at}}).encode())
    zipped = io.BytesIO()
    with zipfile.ZipFile(zipped, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("infinity.json", excepted)
        z.writestr("mods/a.dll", b"\0" + at.encode())
    assert in_file("x.zip", zipped.getvalue()) == [("x.zip/mods/a.dll", at[8:])]
    print("the check sees what it should")


def main(args):
    if args == ["--test"]:
        return test()
    if not args:
        sys.exit(__doc__)
    all_files = files(args)
    if not all_files:
        sys.exit("there is nothing to look at")
    named = [f for p in all_files for f in in_file(str(p), p.read_bytes())]
    for name, address in named:
        print(f"{name}: {address}", file=sys.stderr)
    if named:
        sys.exit("a game server's address is in there: they come from Beholder's list alone")
    print(f"no game server's address in {len(all_files)} files")


main(sys.argv[1:])