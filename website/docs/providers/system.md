---
sidebar_position: 2
title: System
---

# System

These read the operating system directly through the `sys` plugin compiled into comb. Only two spawn a process:
`battery` on macOS (`pmset`) and the Wi-Fi name in `network`.

## hostname

The machine's name. Polled every 10 minutes while read.

| Field | Meaning | Example |
|---|---|---|
| `name` | Full hostname | `laptop.local` |
| `short` | The hostname up to its first `.` | `laptop` |

## user

The user the daemon runs as. Polled every 10 minutes.

| Field | Meaning | Example |
|---|---|---|
| `name` | Login name; absent for a uid with no account entry | `jane` |
| `uid` | Numeric user id | `501` |

## uname

The kernel, as `uname` reports it. Polled hourly.

| Field | Meaning | Example |
|---|---|---|
| `sysname` | Kernel name | `Darwin`, `Linux` |
| `release` | Kernel release | `24.6.0` |
| `version` | Kernel version string | `Darwin Kernel Version 24.6.0: …` |
| `machine` | Hardware architecture | `arm64`, `x86_64` |

## load

The 1, 5 and 15 minute load averages. Polled every 10 seconds.

| Field | Meaning | Example |
|---|---|---|
| `one` | 1-minute average | `2.3916015625` |
| `five` | 5-minute average | `1.873046875` |
| `fifteen` | 15-minute average | `1.4189453125` |

The values are unrounded; round them in a template (`{{ load.one | round(1) }}`).

## uptime

Time since boot. Polled every minute. `days`, `hours` and `minutes` split `seconds` up, so the uptime is
`days`d `hours`h `minutes`m.

| Field | Meaning | Example |
|---|---|---|
| `seconds` | Seconds since boot | `4529149` |
| `days` | Whole days | `52` |
| `hours` | Hours past the last whole day (0–23) | `10` |
| `minutes` | Minutes past the last whole hour (0–59) | `5` |

## battery

The battery's charge and historical trends. Polled every 30 seconds. macOS reads `pmset -g batt`; Linux reads the first
battery under `/sys/class/power_supply`. Core fields (`percent`, `charging`, `status`) persist to the `history` store
with 10-year retention (`max_age='10y', max_rows=0`), while jittery fields (`status_raw`, `time_remaining_secs`) remain
unpersisted. A machine with no battery has no `battery` fields.

| Field | Meaning | Example |
|---|---|---|
| `percent` | Charge, 0–100 (persisted 10y) | `80` |
| `charging` | Whether it is charging (persisted 10y) | `false` |
| `status` | `charging`, `discharging`, `charged`, `calculating` or `unknown` (persisted 10y) | `discharging` |
| `time_remaining_secs` | OS-reported seconds to empty or full; absent when there is no estimate | `7200` |
| `status_raw` | Linux only: the kernel's own status word | `Discharging` |
| `trend` | Client template: `charging`, `discharging`, or `holding` from the last 15m of `battery.percent` history; absent with `< 2` samples | `discharging` |
| `rate_per_hour` | Client template: `% / hr` over the last 30m (`\| rate('1h')`); negative while discharging; absent with `< 2` samples | `-12.5` |
| `time_remaining_estimated_secs` | Client template: prefers OS `time_remaining_secs`, otherwise estimates from `percent` and `rate_per_hour` | `7200` |

## network

The network connection. Polled every 10 seconds.

| Field | Meaning | Example |
|---|---|---|
| `interface` | The preferred interface: an `en*` one on macOS, the default route's on Linux | `en0` |
| `ip` | Its IPv4 address | `192.168.1.42` |
| `ipv6` | The first routable IPv6 address | `fd00::1c87:ef81:7850:3561` |
| `vpn_active` | Whether a VPN interface is up | `true` |
| `vpn_name` | The first VPN interface | `utun0` |
| `ssid` | Wi-Fi network name; absent on macOS 14.4 and later, which removed the `airport` tool | `HomeNet` |
| `online` | Whether there is an address at all | `true` |

On Linux the SSID comes from `nmcli`, else `iw`.

## sudo

Whether `sudo` would run without asking for a password: the user's sudo timestamp is under five minutes old. Polled
every 30 seconds.

| Field | Meaning | Example |
|---|---|---|
| `active` | Whether sudo is cached | `true` |

It reads `/var/run/sudo/ts/$USER`, else `/run/sudo/ts/$USER`. Where that directory is readable only by root (many
Linux systems), and always on macOS, which keeps its timestamps under `/var/db/sudo`, `active` is absent rather than
`false`.
