#!/usr/bin/env python3
"""Journal horodaté de la disponibilité et de l'état des lampes, lu sur le Localux local (sur le Pi, en root).

    sudo python3 lamps-watch.py            # une ligne par changement, jusqu'à Ctrl+C
    sudo python3 lamps-watch.py detail     # idem, avec luminosité, blanc et couleur
    sudo python3 lamps-watch.py probe <id> # une commande « éteindre » chronométrée vers <id>
    sudo python3 lamps-watch.py stats      # temps processeur et mémoire de Localux, trames radio Thread

Le jeton est lu dans /etc/localux/token et n'est jamais affiché. Connexion en boucle locale (127.0.0.1) :
le certificat n'est pas vérifié.
"""
import http.client
import json
import os
import ssl
import subprocess
import sys
import time

TOKEN = open("/etc/localux/token", encoding="utf-8").read().strip()
CONTEXT = ssl._create_unverified_context()


def call(conn, method, path, body=None):
    headers = {"Authorization": f"Bearer {TOKEN}"}
    if body is not None:
        headers["Content-Type"] = "application/json"
    conn.request(method, path, body=json.dumps(body) if body is not None else None, headers=headers)
    response = conn.getresponse()
    text = response.read().decode("utf-8")
    return response.status, (json.loads(text) if text else None)


def stamp():
    return time.strftime("%H:%M:%S") + f".{int(time.time() * 1000) % 1000:03d}"


def describe(d, detail):
    s = d["state"]
    text = f"{d['availability']} {'allumée' if s['on'] else 'éteinte'}"
    if detail:
        if s.get("color_mode") == "color" and s.get("color"):
            shade = f"xy {s['color']['x']:.3f}/{s['color']['y']:.3f}"
        else:
            shade = f"{s.get('color_temperature_k')} K"
        text += f" {s.get('brightness_pct')} % {shade}"
    return text


def watch(detail=False):
    conn = http.client.HTTPSConnection("127.0.0.1", 8443, context=CONTEXT, timeout=10)
    last = {}
    while True:
        try:
            _, devices = call(conn, "GET", "/api/devices")
            for d in devices:
                seen = describe(d, detail)
                if last.get(d["id"]) != seen:
                    print(f"{stamp()} {d['id']} {seen}", flush=True)
                    last[d["id"]] = seen
        except (OSError, http.client.HTTPException) as e:
            print(f"{stamp()} erreur de lecture : {e}", flush=True)
            conn.close()
            conn = http.client.HTTPSConnection("127.0.0.1", 8443, context=CONTEXT, timeout=10)
        time.sleep(0.5)


def probe(device):
    conn = http.client.HTTPSConnection("127.0.0.1", 8443, context=CONTEXT, timeout=60)
    started = time.monotonic()
    status, body = call(conn, "PUT", f"/api/devices/{device}/state", {"on": False})
    detail = body.get("error", "") if isinstance(body, dict) else ""
    print(f"{stamp()} commande vers {device} : HTTP {status} {detail} en {time.monotonic() - started:.1f} s", flush=True)


def stats():
    pid = subprocess.run(["pidof", "localux"], capture_output=True, text=True).stdout.split()[0]
    fields = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    ticks = int(fields[11]) + int(fields[12])  # utime + stime
    status = dict(line.split(":", 1) for line in open(f"/proc/{pid}/status") if ":" in line)
    mac = subprocess.run(["ot-ctl", "counters", "mac"], capture_output=True, text=True).stdout  # splitlines() retire aussi les CR de ot-ctl
    frames = {k.strip(): int(v) for k, v in (line.split(":", 1) for line in mac.splitlines() if ":" in line)
              if k.strip() in ("TxTotal", "RxTotal")}
    print(json.dumps({"t": time.time(), "cpu_s": ticks / os.sysconf("SC_CLK_TCK"),
                      "rss_kb": int(status["VmRSS"].split()[0]), "hwm_kb": int(status["VmHWM"].split()[0]), **frames}))


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "probe":
        probe(sys.argv[2])
    elif sys.argv[1:] == ["stats"]:
        stats()
    else:
        watch(detail=sys.argv[1:] == ["detail"])
