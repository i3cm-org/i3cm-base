#!/usr/bin/env python3
"""Make the stock of a 0.11.3 instance the upgrade tests start from (`dump.sql`, `blobs/`).

Run once with a server built from the tag v0.11.3 and that tag's source tree (for its typecat,
types and the kernel's test module `sample`):

    make.py --server <v0.11.3>/target/debug/i3cm-server --source <v0.11.3> --pg-bin <postgres bin>

It starts a PostgreSQL of its own, runs the 0.11.3 server with the catalog of the base, `sample`
and the module `legacy-1.0.0` (a profile with a condition that also blocks), writes through the
0.11.3 API what an instance holds (tenants, rooms, persons, documents with content, a few versions,
a deleted object, links, parts, assignments, tokens, invitations, generators), stops it and dumps
the database as plain INSERT statements; the content files of the data directory go to `blobs/`.

Made again, the stock has other ids, hashes and times; the tests depend on none of them. They do
depend on its transactions lying before the moment a test first starts 0.12 on it (the history
index is completed only for transactions before that), which holds for any stock made earlier.
"""
import argparse, json, os, shutil, socket, subprocess, sys, tempfile, time, urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def run(cmd, env=None, check=True):
    r = subprocess.run(cmd, env=env, capture_output=True, text=True)
    if check and r.returncode != 0:
        sys.exit(f"{' '.join(cmd)} failed:\n{r.stdout}\n{r.stderr}")
    return r


class Api:
    def __init__(self, base, token):
        self.base, self.token = base, token

    def call(self, method, path, body=None, raw=None, headers=None):
        data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
        h = {"Authorization": f"Bearer {self.token}"}
        if body is not None:
            h["Content-Type"] = "application/json"
        h.update(headers or {})
        req = urllib.request.Request(self.base + path, data=data, method=method, headers=h)
        try:
            with urllib.request.urlopen(req) as r:
                t = r.read()
                return json.loads(t) if t else None
        except urllib.error.HTTPError as e:
            sys.exit(f"{method} {path}: {e.code} {e.read().decode()}")

    def order(self, ops):
        return self.call("POST", "/v1/orders", {"ops": ops})

    def create(self, room, types, ref="x"):
        return self.order([{"op": "create", "ref": ref, "room": room, "types": types}])["created"][ref]


def fill(api, root, name, n):
    """What a tenant holds: rooms, persons, documents with content and versions, sheets in
    folders (parts), a task with links, assignments, a token, an invitation, a generator."""
    rooms = []
    def room(parent, label):
        return api.order([{"op": "create", "ref": "r", "room": parent, "types": {"base:Room": {"name": label}}},
                          {"op": "link", "reference": "base:Room.parent", "from": "r", "to": parent}])["created"]["r"]
    for i in range(3):
        rooms.append(room(root, f"{name} room {i}"))
    sub = room(rooms[0], f"{name} sub")
    people = {}
    for login in ["lea", "max", "ina"]:
        people[login] = api.order([{"op": "create", "ref": "p", "room": root,
                                    "types": {"base:Person": {"firstName": login.title(), "lastName": f"{login}-{name}"}, "base:PersonAccount": {"login": login}}}])["created"]["p"]
    docs = []
    for i in range(n):
        room = [rooms[0], rooms[1], rooms[2], sub][i % 4]
        d = api.create(room, {"sample:Document": {"title": f"{name} document {i}"}})
        # the same bytes in two documents of both tenants (one shared file before 0.12)
        body = (b"shared content\n" if i % 5 == 0 else f"{name} content {i}\n".encode())
        api.call("PUT", f"/v1/objects/{d}/content", raw=body, headers={"Content-Type": "text/plain", "X-Filename": f"doc{i}.txt"})
        if i % 3 == 0:
            api.order([{"op": "update", "id": d, "types": {"sample:Document": {"title": f"{name} document {i} (2)"}}}])
        docs.append(d)
    # a new version of a content, a deleted document
    api.call("PUT", f"/v1/objects/{docs[1]}/content", raw=b"second version\n", headers={"Content-Type": "text/plain"})
    api.order([{"op": "delete", "id": docs[-1]}])
    # sheets as parts of folders (no @inheritsRights: their whole's rights reach them from 0.12)
    for i in range(2):
        f = api.create(rooms[1], {"legacy:Folder": {"name": f"{name} folder {i}"}})
        for j in range(3):
            api.order([{"op": "create", "ref": "s", "room": rooms[1], "types": {"legacy:Sheet": {"title": "open" if j == 0 else f"sheet {j}"}}},
                       {"op": "link", "reference": "legacy:Sheet.folder", "from": "s", "to": f}])
    # a task with links to a carrier and documents, later changed
    t = api.order([{"op": "create", "ref": "t", "room": rooms[2], "types": {"sample:Task": {"subject": f"{name} task", "status": "open"}}},
                   {"op": "link", "reference": "sample:Task.assignees", "from": "t", "to": people["lea"]},
                   {"op": "link", "reference": "sample:Task.concerns", "from": "t", "to": docs[0]}])["created"]["t"]
    api.order([{"op": "update", "id": t, "types": {"sample:Task": {"status": "done"}}}])
    # assignments: a profile with a condition and a block, one without, the base reader
    api.call("POST", "/v1/assignments", {"profile": "legacy:limited", "carrier": people["lea"]})
    api.call("POST", "/v1/assignments", {"profile": "legacy:editor", "carrier": people["max"]})
    api.call("POST", "/v1/assignments", {"profile": "base:reader", "carrier": people["ina"]})
    # credentials and a generator with a template
    api.call("POST", "/v1/tokens", {"account": people["max"], "label": "fixture"})
    api.call("POST", "/v1/invitations", {"account": people["ina"]})
    g = api.call("POST", "/v1/generators", {"rrule": "FREQ=WEEKLY", "target": {"clone": True, "room": rooms[2]}})
    gid = g.get("id") if isinstance(g, dict) else None
    if gid:
        api.call("POST", f"/v1/generators/{gid}/templates", {"types": {"sample:Task": {"subject": "weekly {date}", "status": "open"}}})


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--server", required=True)
    a.add_argument("--source", required=True)
    a.add_argument("--pg-bin", required=True)
    a.add_argument("--documents", type=int, default=12)
    args = a.parse_args()
    work = tempfile.mkdtemp(prefix="stock-0113-")
    pg, data = os.path.join(work, "pg"), os.path.join(work, "data")
    port = free_port()
    run([os.path.join(args.pg_bin, "initdb"), "-D", pg, "-U", "postgres", "--auth=trust", "-E", "UTF8", "--locale=C"])
    run([os.path.join(args.pg_bin, "pg_ctl"), "-D", pg, "-o", f"-p {port} -k {work} -c listen_addresses=127.0.0.1", "-l", os.path.join(work, "pg.log"), "-w", "start"])
    try:
        run([os.path.join(args.pg_bin, "createdb"), "-h", "127.0.0.1", "-p", str(port), "-U", "postgres", "stock"])
        url = f"postgresql://postgres@127.0.0.1:{port}/stock"
        catalog = os.path.join(work, "catalog.json")
        run(["node", os.path.join(args.source, "tools/typecat/typecat.mjs"), os.path.join(args.source, "types"),
             "--module", os.path.join(args.source, "tests/modules/sample"), "--module", os.path.join(HERE, "legacy-1.0.0"), "--out", catalog])
        env = dict(os.environ, I3CM_DATABASE_URL=url, I3CM_CATALOG=catalog, I3CM_DATA_DIR=data, I3CM_PUBLIC_URL="https://stock.example.org")
        env.pop("I3CM_ALLOW_DEVELOPMENT", None)
        tenants = {}
        for name in ["acme", "beta"]:
            out = run([args.server, "init-tenant", name, "--admin", "admin"], env=env).stdout
            tenants[name] = json.loads(out)
        listen = free_port()
        env["I3CM_LISTEN"] = f"127.0.0.1:{listen}"
        srv = subprocess.Popen([args.server, "serve"], env=env, stdout=subprocess.DEVNULL, stderr=open(os.path.join(work, "server.log"), "w"))
        try:
            for _ in range(300):
                try:
                    urllib.request.urlopen(f"http://127.0.0.1:{listen}/health").read()
                    break
                except Exception:
                    time.sleep(0.2)
            for name, init in tenants.items():
                api = Api(f"http://127.0.0.1:{listen}", init["token"])
                fill(api, init["root_room"] if "root_room" in init else init["rootRoom"], name, args.documents if name == "acme" else args.documents // 2)
        finally:
            srv.terminate()
            srv.wait()
        dump = run([os.path.join(args.pg_bin, "pg_dump"), "-h", "127.0.0.1", "-p", str(port), "-U", "postgres", "--inserts", "--no-owner", "--no-privileges", "stock"]).stdout
        # psql meta-commands are not SQL
        dump = "\n".join(l for l in dump.splitlines() if not l.startswith("\\")) + "\n"
        with open(os.path.join(HERE, "dump.sql"), "w") as f:
            f.write(dump)
        out = os.path.join(HERE, "blobs")
        shutil.rmtree(out, ignore_errors=True)
        shutil.copytree(os.path.join(data, "blobs"), out)
        info = {name: {"tenant": i.get("tenant"), "admin": i.get("admin_account") or i.get("adminAccount"), "root": i.get("root_room") or i.get("rootRoom")} for name, i in tenants.items()}
        with open(os.path.join(HERE, "tenants.json"), "w") as f:
            json.dump(info, f, indent=2)
        print(f"dump.sql: {len(dump)} bytes; blobs: {sum(len(fs) for _, _, fs in os.walk(out))} files")
    finally:
        run([os.path.join(args.pg_bin, "pg_ctl"), "-D", pg, "-m", "immediate", "stop"], check=False)
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
