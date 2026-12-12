# NEP Local Gateway

Your NEP microinverter uploads its readings to `www.nepviewer.net` over plain
HTTP. This add-on answers those uploads on your network instead, decodes them,
and publishes them to Home Assistant over MQTT. Sensors appear automatically
under **Settings → Devices & services → MQTT**.

Supported: **BDM-400**, **BDM-800** (`/i.php` uploads) and **BDM-1200-LV**
(`/t.php` uploads, 2025+ firmware).

## Setup

1. **MQTT broker.** Install the **Mosquitto broker** add-on (and the MQTT
   integration) if you don't have it. This add-on picks up the broker and a
   login for itself automatically. To use another broker, set `mqtt_host`
   (and `mqtt_port`, `mqtt_username`, `mqtt_password`) instead.
2. **Port 80.** The inverter only talks to port 80, so this add-on needs port
   80 on your Home Assistant host. It's free on a standard install; if
   another add-on (e.g. a reverse proxy) uses it, this one won't start.
3. **Point the inverter here.** In your LAN DNS, answer `www.nepviewer.net`
   with your Home Assistant host's IP **for the inverter only**. With
   Pi-hole: give the inverter a fixed IP, put it alone in a group, and add a
   regex deny rule assigned only to that group (not *Default*):

   ```
   ^www\.nepviewer\.net$;reply=192.168.1.50
   ```

   Scoping it to the inverter keeps everything else — including this add-on,
   which resolves through your normal DNS — seeing the real cloud.
4. Set `inverter_model` and start the add-on. The first upload creates the
   device in Home Assistant (BDM-1200-LV units report about every 5 minutes).

## Options

| Option | Default | Description |
| :--- | :--- | :--- |
| `inverter_model` | `BDM-1200-LV` | Selects field scales and sensors for `/i.php` uploads. **Set it to your model:** a BDM-800 read with BDM-400 scales under-reads by ~27%. `/t.php` uploads always use BDM-1200-LV decoding. |
| `forward_upstream` | `false` | Also relay every upload to the real NEP cloud, so the NEP app keeps working. Needs the add-on to resolve the *real* `www.nepviewer.net` (step 3). |
| `upstream_url` | *(cloud)* | Override the relay target, e.g. `http://<real-ip>/i.php` if you can't scope DNS to the inverter. |
| `log_level` | `info` | `debug` logs every request. Each upload's raw hex is logged at `info`. |
| `mqtt_host` / `mqtt_port` / `mqtt_username` / `mqtt_password` | *(from Mosquitto add-on)* | Use a different broker. Plain MQTT only (no TLS). |

## Sensors

**BDM-1200-LV:** AC power, PV input 1/2/3 power, daily energy (total and per
input), grid frequency, temperature, internal voltage (diagnostic — not your
grid voltage), error state. Add **Daily Energy** to the Energy dashboard as
solar production. Its scale (≈3.4 Wh per count) is still provisional: if its
totals drift from the NEP app, see the project README.

**BDM-400/800:** AC power, voltage word, frequency, DC current (total and per
channel), reconstructed DC voltage/power, temperature, daily energy, reactive
power, error state, operating mode.

Sensors go *unavailable* when the inverter stops reporting at night.

Prometheus metrics are served at `http://<home-assistant>/metrics`.

## Troubleshooting

- **No device appears:** check the add-on log for `Received POST`. If there
  are none, the inverter isn't reaching the add-on — check the DNS rule
  (Pi-hole's query log should show the inverter's lookups answered with your
  Home Assistant IP) and that port 80 is free.
- **`Failed to parse` warnings:** the payload doesn't match the decoder for
  your firmware. Please open an issue with the logged hex.
