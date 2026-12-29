# gjall

One place where alarms from every system land, are acknowledged, and can later
be turned into tickets.

## Start

```sh
cp .env.example .env            # set DB_PASSWORD
docker compose up -d --build
docker compose run --rm gjall adduser <name>
docker compose run --rm gjall addsource shawk   # prints the key once
```

The web page is on http://localhost:8090. It only listens on the machine itself;
put it behind a reverse proxy with HTTPS to reach it from elsewhere (the login
cookie needs HTTPS or localhost). On a network you trust, `COOKIE_SECURE=false`
allows plain HTTP; passwords then cross that network unencrypted.

## Mail templates

Each kind of mail has its own template in lgjt mailer: `alarm-critical`,
`alarm-warning`, `alarm-reminder` and `alarm-cleared`. `MAIL_TEMPLATE` sets the
prefix (`alarm` by default, empty for plain text). A template can use
`{{status}}`, `{{message}}`, `{{ref}}`, `{{source}}` and `{{color}}` (the status
colour). If the mailer refuses it (unknown name or another field), the alarm is
sent as plain text instead. The subject is always `STATUS: message`.

## Sending alarms

```sh
curl -X POST http://localhost:8090/api/v1/events \
  -H "Authorization: Bearer <source key>" -H "Content-Type: application/json" \
  -d '{"events":[{"ref":"disk-1","status":"critical","message":"disk full"}]}'
```

`status` is `critical`, `warning` or `ok` (cleared). Source and `ref` identify
the alarm, so sending twice changes nothing. Any other fields in an event are
shown when the alarm is folded out on the page.

From shawk: set `ALERT_WEBHOOK_URL=http://<gjall>:8090/api/v1/events` and
`ALERT_WEBHOOK_TOKEN=<source key>`.

## Acknowledging from another system

```sh
curl -X POST http://localhost:8090/api/v1/alarms/disk-1/ack \
  -H "Authorization: Bearer $API_KEY" -H "Content-Type: application/json" \
  -d '{"by":"ticketsystem","ticket":"INC-5531"}'
```

`404` means it is not open. If two sources use the same ref the answer is `409`:
add `?source=<name>`. `GET /api/v1/alarms` with the same key lists what is open.

## Tickets

With `TICKET_WEBHOOK_URL` set, the page gets **Create ticket**, and a critical
alarm nobody acknowledged within 15 minutes is sent by itself. The body is
`ref`, `source`, `status`, `message`, `opened_at`; answer
`{"ticket":"INC-1"}` to have the number stored on the alarm.
