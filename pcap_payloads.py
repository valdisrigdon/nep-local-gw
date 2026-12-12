#!/usr/bin/env python3
"""Pull NEP inverter upload payloads (/i.php, /t.php) out of a tcpdump capture.

No dependencies beyond the Python standard library (no Wireshark/tshark needed).

Usage:
    python3 pcap_payloads.py nep-1200.pcap                 # print one line per upload
    python3 pcap_payloads.py nep-1200.pcap --hex-only      # just the hex, one per line
    python3 pcap_payloads.py nep-1200.pcap --replay http://localhost   # also POST each to nep-gw

Reads classic pcap files (what `tcpdump -w` writes), microsecond or nanosecond,
either byte order, with Ethernet (incl. 802.1Q VLAN tags), Linux cooked (SLL/SLL2)
or raw-IP link types. TCP streams are reassembled, so a request whose headers and
body arrive in separate segments (as the inverter's bare uploads often do) still works.
"""
import argparse
import struct
import sys
import urllib.request
from datetime import datetime


def read_pcap(path):
    """Yield (timestamp, linktype, frame_bytes) for each packet."""
    with open(path, "rb") as f:
        gh = f.read(24)
        if len(gh) < 24:
            sys.exit(f"{path}: not a pcap file (too short)")
        magic = gh[:4]
        if magic in (b"\xd4\xc3\xb2\xa1", b"\x4d\x3c\xb2\xa1"):
            endian = "<"
        elif magic in (b"\xa1\xb2\xc3\xd4", b"\xa1\xb2\x3c\x4d"):
            endian = ">"
        elif magic == b"\x0a\x0d\x0d\x0a":
            sys.exit(f"{path}: this is pcapng. Re-capture with tcpdump -w, or convert: "
                     "editcap -F pcap in.pcapng out.pcap")
        else:
            sys.exit(f"{path}: not a pcap file")
        nanos = magic in (b"\x4d\x3c\xb2\xa1", b"\xa1\xb2\x3c\x4d")
        linktype = struct.unpack(endian + "I", gh[20:24])[0]
        while True:
            ph = f.read(16)
            if len(ph) < 16:
                return
            sec, frac, incl, _orig = struct.unpack(endian + "IIII", ph)
            data = f.read(incl)
            if len(data) < incl:
                return  # truncated last packet (capture was interrupted)
            yield sec + frac / (1e9 if nanos else 1e6), linktype, data


def ip_payload(linktype, frame):
    """Return the IPv4/IPv6 packet inside a link-layer frame, or None."""
    if linktype == 1:  # Ethernet
        off, etype = 14, struct.unpack(">H", frame[12:14])[0]
        while etype in (0x8100, 0x88A8):  # VLAN tags
            etype = struct.unpack(">H", frame[off + 2:off + 4])[0]
            off += 4
    elif linktype == 113:  # Linux cooked v1
        off, etype = 16, struct.unpack(">H", frame[14:16])[0]
    elif linktype == 276:  # Linux cooked v2
        off, etype = 20, struct.unpack(">H", frame[0:2])[0]
    elif linktype in (101, 12, 14):  # raw IP
        return frame
    else:
        return None
    return frame[off:] if etype in (0x0800, 0x86DD) else None


def tcp_segment(ip):
    """Return ((src, sport, dst, dport), seq, payload) for a TCP packet, or None."""
    if not ip:
        return None
    ver = ip[0] >> 4
    if ver == 4:
        ihl = (ip[0] & 0x0F) * 4
        total = struct.unpack(">H", ip[2:4])[0]
        if ip[9] != 6:
            return None
        src, dst = ".".join(map(str, ip[12:16])), ".".join(map(str, ip[16:20]))
        tcp = ip[ihl:total]
    elif ver == 6:
        if ip[6] != 6:  # no extension-header walking; inverter is IPv4 anyway
            return None
        plen = struct.unpack(">H", ip[4:6])[0]
        src, dst = ip[8:24].hex(), ip[24:40].hex()
        tcp = ip[40:40 + plen]
    else:
        return None
    if len(tcp) < 20:
        return None
    sport, dport, seq = struct.unpack(">HHI", tcp[:8])
    doff = (tcp[12] >> 4) * 4
    return (src, sport, dst, dport), seq, tcp[doff:]


def streams(path):
    """Reassemble client->server byte streams. Yields (first_ts, key, bytes)."""
    flows = {}  # key -> {"ts": first ts, "segs": {seq: payload}}
    for ts, lt, frame in read_pcap(path):
        seg = tcp_segment(ip_payload(lt, frame))
        if not seg:
            continue
        key, seq, payload = seg
        if not payload:
            continue
        fl = flows.setdefault(key, {"ts": ts, "segs": {}})
        fl["segs"].setdefault(seq, payload)  # drop retransmissions
    for key, fl in flows.items():
        segs = sorted(fl["segs"].items())
        base, buf = segs[0][0], bytearray()
        for seq, payload in segs:
            off = (seq - base) & 0xFFFFFFFF
            if off >= len(buf):
                buf.extend(b"\x00" * (off - len(buf)))
                buf.extend(payload)
            else:  # overlap: keep what we have, append any new tail
                buf.extend(payload[len(buf) - off:])
        yield fl["ts"], key, bytes(buf)


def http_posts(data):
    """Yield (path, body) for each HTTP POST in a client stream (keep-alive safe)."""
    pos = 0
    while True:
        start = data.find(b"POST ", pos)
        if start < 0:
            return
        hdr_end = data.find(b"\r\n\r\n", start)
        if hdr_end < 0:
            return
        head = data[start:hdr_end].decode("latin-1")
        path = head.split(" ", 2)[1]
        length = None
        for line in head.split("\r\n")[1:]:
            name, _, value = line.partition(":")
            if name.strip().lower() == "content-length":
                length = int(value.strip())
        body_start = hdr_end + 4
        body = data[body_start:body_start + length] if length is not None else data[body_start:]
        yield path, body
        pos = body_start + len(body)


def checksums_ok(p):
    """NEP dual checksum: additive then XOR over bytes 1..n-3."""
    if len(p) < 4 or p[0] != 0x79:
        return False
    s, x = 0, 0
    for b in p[1:-2]:
        s = (s + b) & 0xFF
        x ^= b
    return p[-2] == s and p[-1] == x


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("pcap")
    ap.add_argument("--hex-only", action="store_true", help="print only the hex payloads")
    ap.add_argument("--replay", metavar="BASE_URL",
                    help="POST each payload to this gateway, e.g. http://localhost")
    args = ap.parse_args()

    found = []
    for ts, (src, _sp, _dst, _dp), data in streams(args.pcap):
        for path, body in http_posts(data):
            if path.split("?")[0].endswith((".php",)) and body:
                found.append((ts, src, path, body))
    found.sort()

    if not found:
        sys.exit("No inverter POSTs found. Check the capture filter (host/port 80) "
                 "and that the inverter was reporting while you captured.")

    for ts, src, path, body in found:
        if args.hex_only:
            print(body.hex())
        else:
            when = datetime.fromtimestamp(ts).strftime("%Y-%m-%d %H:%M:%S")
            ok = "ok" if checksums_ok(body) else "BAD"
            print(f"{when}  {src:15}  {path:7}  {len(body):3}B  checksum {ok:3}  {body.hex()}")
        if args.replay:
            url = args.replay.rstrip("/") + path.split("?")[0]
            req = urllib.request.Request(url, data=body, method="POST")
            try:
                with urllib.request.urlopen(req, timeout=5) as r:
                    reply = r.read().decode("latin-1", "replace").strip()
                print(f"    -> {url}: HTTP {r.status} {reply!r}", file=sys.stderr)
            except Exception as e:
                print(f"    -> {url}: FAILED {e}", file=sys.stderr)

    if not args.hex_only:
        print(f"\n{len(found)} upload(s).", file=sys.stderr)


if __name__ == "__main__":
    main()
