#!/usr/bin/env python3
"""The PCs of the Phone Sync UI tests, all on this machine's loopback.

    cargo build --release -p totems-core --example sync_serve
    python3 -I ios/stand_ins.py &
    TEST_RUNNER_SYNC_STAGE=47990 xcodebuild test -project ios/TotemsProof.xcodeproj \\
        -scheme TotemsProof ... -only-testing:TotemsProofUITests/SealedSyncTests

A test says what it needs (POST /<command> with JSON, below), so nobody has
to stop and start a server at the right moment. The PCs are core's
sync_serve, the PC's own server code. The machines in a PC's place are here:
they say hello as that PC and answer the rest in ways a PC doesn't. All of
them are announced on lo0 alone, so nothing else on the network finds them,
and with a subtype that the tests browse for (--type), so the tests find
nothing else on this machine.

    serve     {as, name, id, folder, port?, token?, old?, not_ready?}    a PC; again: a new one in its place
    machine   {as, name, id, way, port?, to?, file_way?, rate?, late?}   a machine; again: it changes its ways
    announce  {as, name, id, port}     withdraw {as}     quit {as}     reset {}
    folder    {folder, lists: {name: [files]}}                           what a PC of that folder offers
    about     {as?}                                                      its port, code, lines, what it was asked
    sent      {}                                                         what no machine should have been sent
"""

import argparse, hmac, http.server, json, os, pty, re, shutil, signal, socket, subprocess, sys, tempfile, threading, time, wave

HERE = "127.0.0.1"
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def wait_for(test, seconds=20):
    end = time.time() + seconds
    while time.time() < end:
        if value := test():
            return value
        time.sleep(0.02)
    raise TimeoutError("nothing came of it")


class PC:
    """core's sync_serve on a folder: the server the desktop app has."""

    def __init__(self, stage, name, id, folder, port=0, token=None, old=False, not_ready=False):
        self.lines, self.heard = [], []
        args = [stage.old if old else stage.serve, stage.folder(folder), "--bind", HERE, "--port", str(port), "--name", name, "--id", id]
        args += (["--token", token] if token else []) + (["--not-ready"] if not_ready else [])
        self.process = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        threading.Thread(target=self.read, daemon=True).start()
        self.port = int(wait_for(lambda: self.find(r" on port (\d+)$")))
        if port and self.port != port:
            self.quit()
            raise OSError(f"port {port} is taken")
        wait_for(lambda: self.code)

    def read(self):
        for line in self.process.stdout:
            self.lines.append(line.rstrip())

    def find(self, pattern):
        for line in reversed(self.lines):
            if m := re.search(pattern, line):
                return m[1]

    @property
    def code(self):
        return self.find(r"^CODE (\d{6})$")

    def quit(self):
        self.process.kill()
        self.process.wait()


class Machine:
    """One that stands where a PC should be. `way`: how it answers what a
    paired phone asks (hello it answers as that PC, always):

    plain      200 and a list with nothing in it, no proof
    wrong      the same with a proof that is none
    replay     the PC's own last answer, proof and all, to another request
    503        not ready, no proof
    403 401    the number, and nothing else
    challenge  401 with the question that makes iOS look for a password
    redirect   to the PC itself
    silence    nothing, ever
    endless    200 and no end to it
    drip       200, a byte a second
    pass       passes all on to the PC at the port `to`, and its answer back
               (`rate`: files at so many bytes a second)
    relay      passes all on to a PC at another address, as a machine at the
               PC's old one can. That PC is played here, by its own rule: a
               Mac has no second address that is its alone

    `file_way`: the same for the files alone. `late`: every answer so many
    seconds later."""

    all = []  # every request that any of them was sent
    last = None  # the PC's last proven list, as one that passes things on saw it: status, proof, body
    tokens = []  # and the keys the PC has given out

    def __init__(self, id, name, way, port=0, **more):
        self.heard, self.lines, self.code = [], [], None
        self.become(id, name, way, **more)
        self.open = set()
        self.listener = socket.create_server((HERE, port), backlog=64)
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self.accept, daemon=True).start()

    def become(self, id, name, way, to=0, file_way=None, rate=0, late=0):
        self.id, self.name, self.way, self.to, self.file_way, self.rate, self.late = id, name, way, to, file_way, rate, late

    def accept(self):
        while True:
            try:
                conn, _ = self.listener.accept()
            except OSError:
                return
            self.open.add(conn)
            threading.Thread(target=self.serve, args=(conn,), daemon=True).start()

    def quit(self):
        self.listener.close()
        for conn in list(self.open):
            try:
                conn.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def serve(self, conn):
        conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        f = conn.makefile("rb")
        try:
            while line := f.readline():
                method, path, _ = line.decode("latin-1").split(" ", 2)
                head = []
                while (h := f.readline()) not in (b"\r\n", b""):
                    head.append(h.decode("latin-1").rstrip("\r\n"))
                headers = {k.strip().lower(): v.strip() for k, v in (h.split(":", 1) for h in head)}
                body = f.read(int(headers.get("content-length", 0)))
                asked = {"at": time.time(), "way": self.way, "method": method, "path": path, "headers": headers, "body": body.decode("latin-1")}
                self.heard.append(asked)
                Machine.all.append(asked)
                if not self.answer(conn, asked, body):
                    return
        except (OSError, ValueError):
            pass
        finally:
            self.open.discard(conn)
            conn.close()

    def say(self, conn, status, body=b"", *more):
        head = [f"HTTP/1.1 {status} Said", f"Content-Length: {len(body)}", *more]
        conn.sendall("\r\n".join(head).encode() + b"\r\n\r\n" + body)
        return True

    def answer(self, conn, asked, body):
        way = self.way
        if asked["path"].startswith("/v1/file/") and self.file_way:
            way = self.file_way
        time.sleep(600 if way == "silence" else self.late)
        if way == "pass":
            return self.hand_on(conn, asked, body)
        if asked["path"] == "/v1/hello":
            return self.say(conn, 200, json.dumps({"v": 1, "name": self.name, "id": self.id}).encode(), "Content-Type: application/json")
        nothing = json.dumps({"v": 1, "name": self.name, "id": self.id, "files": [], "playlists": []}).encode()
        if way == "plain":
            return self.say(conn, 200, nothing)
        if way == "wrong":
            return self.say(conn, 200, nothing, "X-Totems-Proof: " + "0123456789abcdef" * 4)
        if way == "replay":
            status, proof, old = Machine.last
            return self.say(conn, status, old, "X-Totems-Proof: " + proof)
        if way == "relay":
            # Sealed is the address that the phone dialled, this one, and a
            # PC takes a seal for its own alone.
            asked["fits here"] = self.fits(asked, body, HERE)
            return self.hand_on(conn, asked, body) if self.fits(asked, body, "192.168.1.30") else self.say(conn, 403)
        if way == "challenge":
            return self.say(conn, 401, b"", 'WWW-Authenticate: Basic realm="Totems"')
        if way == "redirect":
            return self.say(conn, 307, b"", f"Location: http://{HERE}:{self.to}{asked['path']}")
        if way in ("endless", "drip"):
            conn.sendall(b"HTTP/1.1 200 Said\r\nContent-Type: application/json\r\nX-Totems-Proof: " + b"0" * 64 + b"\r\n\r\n" + nothing[:-1])
            while True:
                piece = b" " * (1 << 16 if way == "endless" else 1)
                conn.sendall(piece)
                asked["sent"] = asked.get("sent", 0) + len(piece)
                if way == "drip":
                    time.sleep(1)
        return self.say(conn, int(way))

    def fits(self, asked, body, address):
        """Whether the request is sealed for this address, with a key that the PC gave out."""
        nonce, _, mac = asked["headers"].get("x-totems-auth", "").partition(" ")
        text = f"totems request 1\n{asked['method']}\n{address}\n{asked['path']}\n{nonce}\n".encode() + body
        return any(hmac.new(key.encode(), text, "sha256").hexdigest() == mac for key in Machine.tokens)

    def hand_on(self, conn, asked, body):
        """To the PC, from this machine: it sees this machine's address, and the phone's request as it came."""
        with socket.create_connection((HERE, self.to), timeout=30) as pc:
            head = [f"{asked['method']} {asked['path']} HTTP/1.1"] + [f"{k}: {v}" for k, v in asked["headers"].items() if k != "connection"] + ["Connection: close"]
            pc.sendall("\r\n".join(head).encode("latin-1") + b"\r\n\r\n" + body)
            back = pc.makefile("rb")
            lines = []
            while (h := back.readline()) not in (b"\r\n", b""):
                lines.append(h.decode("latin-1").rstrip("\r\n"))
            if not lines:
                return False
            status = int(lines[0].split(" ")[1])
            headers = {k.strip().lower(): v.strip() for k, v in (h.split(":", 1) for h in lines[1:])}
            asked["status"] = status
            lines = [h for h in lines if not h.lower().startswith("connection:")]
            conn.sendall("\r\n".join(lines).encode("latin-1") + b"\r\n\r\n")
            left, whole = int(headers.get("content-length", 0)), b""
            is_file = asked["path"].startswith("/v1/file/")
            while left > 0:
                piece = back.read(min(left, 16384 if is_file and self.rate else 262144))
                if not piece:
                    return False
                left -= len(piece)
                if not is_file:
                    whole += piece
                conn.sendall(piece)
                if is_file and self.rate:
                    time.sleep(len(piece) / self.rate)
            if asked["path"] == "/v1/manifest" and "x-totems-proof" in headers:
                Machine.last = (status, headers["x-totems-proof"], whole)
            if asked["path"] == "/v1/pair" and status == 200:
                Machine.tokens.append(json.loads(whole)["token"])
        return True


class Stage:
    def __init__(self, serve, old, type):
        self.serve, self.old, self.type = serve, old, type
        self.cast, self.said, self.lock = {}, {}, threading.Lock()
        self.dir = tempfile.mkdtemp(prefix="stand-ins-")

    # ------------------------------------------------------------ what a PC offers

    def folder(self, name):
        path = os.path.join(self.dir, name)
        os.makedirs(os.path.join(path, "Playlists"), exist_ok=True)
        return path

    def do_folder(self, folder, lists):
        """Playlists of short sounds, laid out as File > Export for Phone does: 24 KB, "big" ones 4 MB, "empty" ones nothing."""
        path = self.folder(folder)
        for old in os.listdir(os.path.join(path, "Playlists")):
            os.remove(os.path.join(path, "Playlists", old))
        for name, files in lists.items():
            for i, file in enumerate(files):
                whole = os.path.join(path, "F", folder, file + ".wav")
                if not os.path.exists(whole):
                    os.makedirs(os.path.dirname(whole), exist_ok=True)
                    with open(whole, "wb") as f:
                        if not file.startswith("empty"):
                            with wave.open(f, "wb") as w:
                                w.setparams((1, 2, 8000, 0, "NONE", ""))
                                w.writeframes(bytes((i + n) % 7 for n in range(700)) * (6000 if file.startswith("big") else 34))
            with open(os.path.join(path, "Playlists", name + ".new"), "w") as f:
                f.write("#EXTM3U\n" + "".join(f"../F/{folder}/{file}.wav\n" for file in files))
            os.rename(f.name, os.path.join(path, "Playlists", name + ".m3u8"))
        return {}

    # -------------------------------------------------------------- who is there

    def take(self, name, one):
        if old := self.cast.pop(name, None):
            old.quit()
        self.cast[name] = one = one()
        return self.do_about(name)

    def do_serve(self, **who):
        return self.take(who.pop("as"), lambda: PC(self, **who))

    def do_machine(self, **who):
        name = who.pop("as")
        now = self.cast.get(name)
        if isinstance(now, Machine) and who.get("port", now.port) == now.port:
            who.pop("port", None)
            now.become(**who)
            return self.do_about(name)
        return self.take(name, lambda: Machine(**who))

    def do_quit(self, **who):
        self.do_withdraw(**who)
        if one := self.cast.pop(who["as"], None):
            one.quit()
        return {}

    def do_announce(self, name, id, port, **who):
        self.do_withdraw(**who)
        # (It writes a line as it happens to a terminal alone.)
        ours, its = pty.openpty()
        args = ["dns-sd", "-i", "lo0", "-R", name, self.type, "local", str(port), "v=1", f"name={name}", f"id={id}"]
        self.said[who["as"]] = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=its)
        os.close(its)
        with os.fdopen(ours, "rb", 0) as said:
            text = b""
            while b"registered and active" not in text:
                text += said.read(4096)
        return {}

    def do_withdraw(self, **who):
        if one := self.said.pop(who["as"], None):
            one.kill()
            one.wait()
        return {}

    def do_about(self, name=None, **who):
        one = self.cast.get(name or who.get("as"))
        if not one:
            return {"type": self.type}
        return {"port": one.port, "code": one.code or "", "lines": one.lines, "heard": one.heard, "tokens": Machine.tokens}

    def do_sent(self):
        """The requests with the key in them, those without a seal, those sealed for another address than the one
        that was dialled, and those with the number of one before."""
        bearer, unsealed, elsewhere, seen, twice = [], [], [], set(), []
        for asked in Machine.all:
            what, seal = f"{asked['method']} {asked['path']} ({asked['way']})", asked["headers"].get("x-totems-auth", "")
            if "authorization" in asked["headers"] or any(t in json.dumps(asked) for t in Machine.tokens):
                bearer.append(what)
            if asked["path"] not in ("/v1/hello", "/v1/pair"):
                if not re.fullmatch("[0-9a-f]{32} [0-9a-f]{64}", seal):
                    unsealed.append(what)
                if asked.get("fits here") is False:
                    elsewhere.append(what)
                if seal[:32] in seen:
                    twice.append(what)
                seen.add(seal[:32])
        return {"asked": len(Machine.all), "bearer": bearer, "unsealed": unsealed, "elsewhere": elsewhere, "twice": twice}

    def do_reset(self):
        for name in list(self.cast) + list(self.said):
            self.do_quit(**{"as": name})
        Machine.last = None
        Machine.all.clear()
        Machine.tokens.clear()
        shutil.rmtree(self.dir, ignore_errors=True)
        os.makedirs(self.dir)
        return {}

    def close(self):
        self.do_reset()
        shutil.rmtree(self.dir, ignore_errors=True)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--port", type=int, default=47990)
    p.add_argument("--type", default="_totems._tcp,_ui")
    p.add_argument("--serve", default=os.path.join(ROOT, "target/release/examples/sync_serve"))
    p.add_argument("--old", default="", help="a sync_serve of before the seals (built from 5720a0a)")
    given = p.parse_args()
    stage = Stage(given.serve, given.old, given.type)

    class Door(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            asked = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
            try:
                with stage.lock:
                    status, said = 200, getattr(stage, "do_" + self.path.strip("/"))(**asked)
            except Exception as e:
                status, said = 500, {"error": f"{type(e).__name__}: {e}"}
            body = json.dumps(said).encode()
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    door = http.server.ThreadingHTTPServer((HERE, given.port), Door)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    print(f"port {given.port}, announced as {given.type}", flush=True)
    try:
        door.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        stage.close()


if __name__ == "__main__":
    main()
