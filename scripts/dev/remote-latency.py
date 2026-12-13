#!/usr/bin/env python3
"""Measure the latency a remote client sees against a burrata-daemon.

  scripts/dev/remote-latency.py --url https://host:port --token-file PATH \
      [--track-id ID] [--proxy-delay-ms 55] [--insecure]

--token-file (or env BURRATA_TOKEN) supplies the bearer token; it is never
printed. With --proxy-delay-ms the script starts a userspace TCP delay proxy in
front of --url (one-way delay, so RTT = 2x) and measures through it; this is
the no-root stand-in for `tc netem`. It only issues GETs and the same calls a
web client makes; --track-id enables the sign + HEAD/GET play chain (do NOT
point it at a real service that is not yours to play on).

Reports: TCP connect, TLS handshake, negotiated ALPN, index TTFB (cold and
reused connection), a cheap tool call, and the play chain (sign -> first audio
byte) with the round-trip count. Output is one JSON object.
"""
import argparse, asyncio, gzip, json, os, socket, ssl, sys, time, urllib.parse


async def pipe(r, w, delay):
    q = asyncio.Queue()

    async def reader():
        try:
            while data := await r.read(65536):
                await q.put((time.monotonic() + delay, data))
        finally:
            await q.put(None)

    async def writer():
        while (item := await q.get()) is not None:
            at, data = item
            wait = at - time.monotonic()
            if wait > 0:
                await asyncio.sleep(wait)
            w.write(data)
            await w.drain()
        w.close()

    await asyncio.gather(reader(), writer(), return_exceptions=True)


async def run_proxy(host, port, delay_s):
    async def handle(cr, cw):
        try:
            await asyncio.sleep(delay_s)  # the SYN/SYN-ACK leg
            ur, uw = await asyncio.open_connection(host, port)
        except OSError:
            cw.close()
            return
        # Connection setup costs one extra RTT in reality: model the SYN-ACK.
        await asyncio.sleep(delay_s)
        await asyncio.gather(pipe(cr, uw, delay_s), pipe(ur, cw, delay_s))

    server = await asyncio.start_server(handle, "127.0.0.1", 0)
    return server, server.sockets[0].getsockname()[1]


def ctx(insecure):
    c = ssl.create_default_context()
    if insecure:
        c.check_hostname = False
        c.verify_mode = ssl.CERT_NONE
    c.set_alpn_protocols(["http/1.1"])  # this script speaks h1; report server's h2 offer separately
    return c


class Conn:
    def __init__(self, host, port, tls, insecure, nodelay=True):
        self.host, self.port, self.tls, self.insecure = host, port, tls, insecure
        self.nodelay = nodelay
        self.rtts = 0
        self.t = {}

    async def open(self):
        t0 = time.monotonic()
        self.r, self.w = await asyncio.open_connection(self.host, self.port)
        sock = self.w.get_extra_info("socket")
        if self.nodelay:
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.t["tcp_ms"] = (time.monotonic() - t0) * 1000
        if self.tls:
            t1 = time.monotonic()
            await self.w.start_tls(ctx(self.insecure), server_hostname=self.host) if hasattr(self.w, "start_tls") else None
            self.t["tls_ms"] = (time.monotonic() - t1) * 1000
        return self

    async def request(self, method, path, headers=None, body=None, read_body=True, max_body=None):
        h = {"Host": getattr(self, "host_header", None) or f"{self.host}:{self.port}", "Accept-Encoding": "identity", "Connection": "keep-alive"}
        h.update(headers or {})
        if body is not None:
            h["Content-Length"] = str(len(body))
        req = f"{method} {path} HTTP/1.1\r\n" + "".join(f"{k}: {v}\r\n" for k, v in h.items()) + "\r\n"
        t0 = time.monotonic()
        self.w.write(req.encode() + (body or b""))
        await self.w.drain()
        head = await self.r.readuntil(b"\r\n\r\n")
        ttfb = (time.monotonic() - t0) * 1000
        lines = head.decode("latin-1").split("\r\n")
        status = int(lines[0].split()[1])
        hd = {k.lower(): v for k, v in (l.split(": ", 1) for l in lines[1:] if ": " in l)}
        first = None
        got = b""
        if method != "HEAD" and read_body:
            n = int(hd.get("content-length", "0")) if "content-length" in hd else None
            want = min(n, max_body) if (n is not None and max_body) else n
            if hd.get("transfer-encoding") == "chunked":
                while True:
                    size = int((await self.r.readline()).strip(), 16)
                    if size == 0:
                        await self.r.readline()
                        break
                    piece = await self.r.readexactly(size)
                    await self.r.readline()
                    if first is None:
                        first = (time.monotonic() - t0) * 1000
                    got += piece
                    if max_body:
                        break
            elif want:
                got = await self.r.readexactly(min(want, 1))
                first = (time.monotonic() - t0) * 1000
                if n <= 1_000_000 and not max_body:
                    got += await self.r.readexactly(n - 1)
        return {"status": status, "ttfb_ms": ttfb, "first_byte_ms": first, "headers": hd, "body": got}


async def alpn_offer(host, port, insecure):
    c = ssl.create_default_context()
    if insecure:
        c.check_hostname = False
        c.verify_mode = ssl.CERT_NONE
    c.set_alpn_protocols(["h2", "http/1.1"])
    r, w = await asyncio.open_connection(host, port, ssl=c, server_hostname=host)
    proto = w.get_extra_info("ssl_object").selected_alpn_protocol()
    w.close()
    return proto


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--url", required=True)
    ap.add_argument("--token-file")
    ap.add_argument("--track-id")
    ap.add_argument("--proxy-delay-ms", type=float, default=0, help="one-way delay; RTT = 2x")
    ap.add_argument("--insecure", action="store_true", help="skip certificate verification (self-signed daemon)")
    ap.add_argument("--no-nodelay", action="store_true")
    ap.add_argument("--gzip", action="store_true", help="send Accept-Encoding: gzip on the index/tool call")
    a = ap.parse_args()
    token = os.environ.get("BURRATA_TOKEN") or (open(a.token_file).read().strip() if a.token_file else None)
    u = urllib.parse.urlparse(a.url)
    tls = u.scheme == "https"
    host, port = u.hostname, u.port or (443 if tls else 80)
    out = {"url_scheme": u.scheme, "proxy_one_way_ms": a.proxy_delay_ms}
    server = None
    if a.proxy_delay_ms:
        server, pport = await run_proxy(host, port, a.proxy_delay_ms / 1000)
        host_c, port_c = "127.0.0.1", pport
    else:
        host_c, port_c = host, port
    enc = {"Accept-Encoding": "gzip"} if a.gzip else {}

    async def conn():
        c = Conn(host_c, port_c, False, a.insecure, not a.no_nodelay)
        c.host_header = f"{host}:{port}"
        await c.open()
        if tls:
            t1 = time.monotonic()
            # asyncio StreamWriter.start_tls (3.11+)
            await c.w.start_tls(ctx(a.insecure), server_hostname=host if not a.insecure else None)
            c.t["tls_ms"] = (time.monotonic() - t1) * 1000
        return c

    if tls:
        out["alpn_selected_when_offering_h2"] = await alpn_offer(host_c, port_c, a.insecure)
    c = await conn()
    out["tcp_connect_ms"] = round(c.t["tcp_ms"], 1)
    out["tls_handshake_ms"] = round(c.t.get("tls_ms", 0), 1)
    idx = await c.request("GET", "/", enc)
    out["index_cold_ttfb_ms"] = round(idx["ttfb_ms"], 1)
    out["index_content_encoding"] = idx["headers"].get("content-encoding", "none")
    idx2 = await c.request("GET", "/", enc)
    out["index_reused_ttfb_ms"] = round(idx2["ttfb_ms"], 1)
    if token:
        auth = {"Authorization": f"Bearer {token}", "Content-Type": "application/json", "X-Burrata-Request": "1", **enc}
        body = json.dumps({"name": "get_app_status", "arguments": {}}).encode()
        r = await c.request("POST", "/v1/call", auth, body)
        out["tool_call_reused_ms"] = round(r["ttfb_ms"], 1)
        out["tool_call_status"] = r["status"]
        out["tool_call_content_encoding"] = r["headers"].get("content-encoding", "none")
        if a.track_id:
            t0 = time.monotonic()
            for probe in (False, True):
                s = await c.request("POST", "/v1/stream/sign", auth,
                                    json.dumps({"trackId": a.track_id, **({"probe": True} if probe else {})}).encode())
                if s["status"] != 200:
                    out[f"sign_probe={probe}"] = f"HTTP {s['status']}"
                    continue
                raw = s["body"]
                doc = json.loads(gzip.decompress(raw) if s["headers"].get("content-encoding") == "gzip" else raw)
                url = doc["url"]
                steps = [("sign", s["ttfb_ms"])]
                chain0 = time.monotonic() - s["ttfb_ms"] / 1000
                rounds = 1
                if "info" not in doc:
                    h = await c.request("HEAD", url, {})
                    steps.append(("HEAD", h["ttfb_ms"]))
                    rounds += 1
                g = await c.request("GET", url, {"Range": "bytes=0-"}, max_body=1)
                steps.append(("GET first byte", g["first_byte_ms"] or g["ttfb_ms"]))
                rounds += 1
                total = (time.monotonic() - chain0) * 1000
                out[f"play_chain_probe={probe}"] = {
                    "round_trips": rounds, "total_ms": round(total, 1),
                    "steps_ms": {k: round(v, 1) for k, v in steps}, "status": g["status"],
                }
                c.w.close()
                c = await conn()
    c.w.close()
    print(json.dumps(out, indent=2))
    if server:
        server.close()


asyncio.run(main())
