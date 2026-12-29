# Alarm system: design (draft for approval)

Name: **gjall**, after Gjallarhorn.

## Why

One place where alarms from every system land, are acknowledged, and can later
be turned into tickets. Shawk detects, gjall handles, the ticket system tracks
the work. No ticket system exists yet.

## First version

**Receive.** `POST /api/v1/events` with a bearer key per source:

```json
{"events": [{"ref": "SH-3f9a2c1b", "status": "critical",
             "message": "tellus: disk / above 90%", "time": "2026-12-28T15:30:00Z"}]}
```

- `status` is `critical`, `warning` or `ok` (cleared). Extra fields are kept and shown when an alarm is folded out,
  so this matches what shawk's webhook already sends, plus `ref`.
- An alarm is identified by source and `ref`. Sending the same event twice
  changes nothing.
- A warning that becomes critical needs a new acknowledgement.

**List.** As in the sketch: open alarms, worst and oldest first, with
Acknowledge and Close. Close is for alarms whose source never says `ok`.
History is kept 90 days. Interface texts are English.

**Acknowledge.** In the web, or `POST /api/v1/alarms/{ref}/ack` with
`{"by": "...", "ticket": "optional"}` and an API key.

**Notify.** Mail through lgjt mailer when an alarm opens or gets worse, one
reminder per hour while nobody has acknowledged, and a mail when it clears.

**Tickets, switched off until there is an address.** With `TICKET_WEBHOOK_URL`
set, **Create ticket** appears, and critical alarms unacknowledged for 15
minutes are sent automatically, once. The answer may return a ticket number,
which is stored on the alarm.

**Watching gjall itself.** Gjall pings `HEARTBEAT_URL` once a minute. shawk sends no
mail, so point it, and shawk's own heartbeat, at a watcher outside the host.

## Changes in shawk

Each alarm gets a `ref` that stays the same from open to cleared and survives a
restart. Nothing else is needed.

## Not included

On-call schedules, SMS, roles, comments, its own ticket handling.

## Constraints

Own repository. Rust (axum), Postgres, lgjt-ui, Docker Compose. Users and
source keys are created from the command line, as in shawk.

## Approaches

| Way | For | Against |
|---|---|---|
| **Own repository (chosen)** | Runs and fails separately from shawk | Some setup repeated |
| Crate inside shawk | Faster start | One release and one failure takes both |
| Ready-made product | Nothing to build | Not what you want |

## Left to the builder

Database schema, page layout details, how often the reminder job runs.
