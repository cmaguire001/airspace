# Airspace dashboard

| From | Open |
| --- | --- |
| Daemon host | `http://127.0.0.1:7461` |
| Tailnet | On the daemon host, run `tailscale serve --bg http://127.0.0.1:7461`. Open the HTTPS tailnet name it prints. |
| SSH | Run `ssh -N -L 7461:127.0.0.1:7461 user@host`, then open `http://127.0.0.1:7461` locally. |
| LAN | Set `lan = "192.168.1.10:7461"` under `[dashboard]` using the host's LAN address, then open `http://192.168.1.10:7461`. LAN access is off by default. It uses plain HTTP, so the token crosses the LAN unencrypted. |

`[dashboard]` changes take effect on the next daemon restart.

Run `aspc dashboard token` on the daemon host to mint and print the token. Paste it into the dashboard's **View only** field and select **Unlock**. The browser stores it in local storage and clears it when the daemon refuses it. Run `aspc dashboard token --rotate` to replace it.

A remote caller can never submit a run, gate, or repro, attach to a request, mint or rotate a token, or change any `dashboard.*` setting, even with a valid token.

## Demo

The demo uses Bash, Cargo, Python 3, jq, curl, flock, and GNU timeout. Run from the checkout root.

```bash
bash crates/airspace-web/demo/start.sh
```

Wait for the script to print `Dashboard http://127.0.0.1:7499`, then open that URL. For the idle view, run `bash crates/airspace-web/demo/seed.sh idle` in another terminal. Pass the printed demo state directory after `idle` to select a session. Stop the demo with Ctrl+C.

To check the dashboard and stop the demo automatically, run `bash crates/airspace-web/demo/start.sh --smoke`.
