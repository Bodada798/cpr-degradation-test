#!/usr/bin/python3
"""Time-restricted, byte-preserving loopback gateway for CPR /v1 traffic."""
import asyncio
import contextlib
import datetime as dt
import hashlib
import json
import logging
import math
import os
import re
import socket
import struct
from dataclasses import asdict, dataclass, replace
from pathlib import Path
from zoneinfo import ZoneInfo

ZONE = ZoneInfo('Asia/Shanghai')
MAX_FRAME_BYTES = 128 * 1024 * 1024
JITTER_MINUTES = 30
DAY_MINUTES = 24 * 60


def parse_hhmm(value: str) -> int:
    if not isinstance(value, str) or not re.fullmatch(r'(?:[01]\d|2[0-3]):[0-5]\d', value, re.ASCII):
        raise ValueError('invalid interval')
    hour, minute = map(int, value.split(':'))
    return hour * 60 + minute


def fmt_hhmm(minutes_of_day: int) -> str:
    m = minutes_of_day % DAY_MINUTES
    return f'{m // 60:02d}:{m % 60:02d}'


def daily_jitter_minutes(date_iso: str, kind: str, max_jitter: int = JITTER_MINUTES) -> int:
    """Deterministic per-Beijing-day pseudo-random offset in [-max_jitter, +max_jitter] minutes."""
    if max_jitter <= 0:
        return 0
    digest = hashlib.sha256(f'cpr-relay-hours:v1:{date_iso}:{kind}'.encode('ascii')).digest()
    span = max_jitter * 2 + 1
    return (int.from_bytes(digest[:8], 'big') % span) - max_jitter


@dataclass(frozen=True)
class Hours:
    enabled: bool = True
    start: str = '01:00'
    end: str = '07:00'
    version: int = 1
    jitter_minutes: int = JITTER_MINUTES

    def __post_init__(self):
        if type(self.enabled) is not bool or type(self.version) is not int or self.version < 1:
            raise ValueError('invalid flag or version')
        if type(self.jitter_minutes) is not int or not (0 <= self.jitter_minutes <= 60):
            raise ValueError('invalid jitter')
        start_m = parse_hhmm(self.start)
        end_m = parse_hhmm(self.end)
        if start_m == end_m:
            raise ValueError('invalid interval')
        # Keep the pause and open durations strictly positive even under worst-case ±jitter.
        pause_len = (end_m - start_m) % DAY_MINUTES
        open_len = DAY_MINUTES - pause_len
        min_gap = self.jitter_minutes * 2 + 1
        if pause_len < min_gap or open_len < min_gap:
            raise ValueError('interval too short for daily jitter')

    def pause_interval_for_day(self, day: dt.date) -> tuple[dt.datetime, dt.datetime]:
        """Return the concrete [pause_start, pause_end) interval anchored to Beijing calendar `day`."""
        base_start = parse_hhmm(self.start)
        base_end = parse_hhmm(self.end)
        day_iso = day.isoformat()
        start_offset = daily_jitter_minutes(day_iso, 'start', self.jitter_minutes)
        end_offset = daily_jitter_minutes(day_iso, 'end', self.jitter_minutes)

        midnight = dt.datetime(day.year, day.month, day.day, tzinfo=ZONE)
        pause_start = midnight + dt.timedelta(minutes=base_start + start_offset)
        end_day_shift = 0 if base_start < base_end else 1
        pause_end = midnight + dt.timedelta(days=end_day_shift, minutes=base_end + end_offset)
        return pause_start, pause_end

    def active_pause_interval(self, now: dt.datetime) -> tuple[dt.datetime, dt.datetime] | None:
        if not self.enabled:
            return None
        local = now.astimezone(ZONE)
        today = local.date()
        for delta in (-1, 0, 1):
            start_dt, end_dt = self.pause_interval_for_day(today + dt.timedelta(days=delta))
            if start_dt <= local < end_dt:
                return start_dt, end_dt
        return None

    def next_pause_interval(self, now: dt.datetime) -> tuple[dt.datetime, dt.datetime]:
        local = now.astimezone(ZONE)
        today = local.date()
        for delta in (-1, 0, 1, 2):
            start_dt, end_dt = self.pause_interval_for_day(today + dt.timedelta(days=delta))
            if start_dt > local:
                return start_dt, end_dt
        return self.pause_interval_for_day(today + dt.timedelta(days=2))

    def display_pause_interval(self, now: dt.datetime) -> tuple[dt.datetime, dt.datetime]:
        """Interval to display for 'today': current active pause if paused, else the next upcoming pause."""
        active = self.active_pause_interval(now)
        if active is not None:
            return active
        local = now.astimezone(ZONE)
        today = local.date()
        for delta in (-1, 0, 1, 2):
            start_dt, end_dt = self.pause_interval_for_day(today + dt.timedelta(days=delta))
            if end_dt > local:
                return start_dt, end_dt
        return self.pause_interval_for_day(today + dt.timedelta(days=1))

    def restricted(self, now: dt.datetime) -> bool:
        return self.active_pause_interval(now) is not None

    def error_at(self, now: dt.datetime):
        interval = self.active_pause_interval(now)
        if interval is not None:
            start_s = interval[0].strftime('%H:%M')
            end_s = interval[1].strftime('%H:%M')
        else:
            start_s, end_s = self.start, self.end
        msg = f'当前为北京时间 {start_s}–{end_s}，CPR API 暂停调用，请在北京时间 {end_s} 后重试。'
        return {'type': 'permission_error', 'code': 'api_access_hours_restricted', 'message': msg}

    @property
    def error(self):
        return self.error_at(dt.datetime.now(ZONE))

    def to_storage(self) -> dict:
        return {
            'enabled': self.enabled,
            'start': self.start,
            'end': self.end,
            'version': self.version,
            'jitter_minutes': self.jitter_minutes,
        }

    def to_reply(self, now: dt.datetime) -> dict:
        data = self.to_storage()
        eff_start, eff_end = self.display_pause_interval(now)
        data['effective_start'] = eff_start.strftime('%H:%M')
        data['effective_end'] = eff_end.strftime('%H:%M')
        data['effective_date'] = eff_start.date().isoformat()
        data['effective_start_ms'] = int(eff_start.timestamp() * 1000)
        data['effective_end_ms'] = int(eff_end.timestamp() * 1000)
        data['paused_now'] = self.restricted(now)
        return data


def next_time(now, hhmm):
    local = now.astimezone(ZONE)
    hour, minute = map(int, hhmm.split(':'))
    cutoff = local.replace(hour=hour, minute=minute, second=0, microsecond=0)
    if cutoff <= local:
        cutoff += dt.timedelta(days=1)
    return cutoff


def ws_frame(payload, opcode=1):
    size = len(payload)
    if size < 126:
        header = bytes([0x80 | opcode, size])
    elif size <= 65535:
        header = bytes([0x80 | opcode, 126]) + struct.pack('!H', size)
    else:
        header = bytes([0x80 | opcode, 127]) + struct.pack('!Q', size)
    return header + payload


class Gateway:
    def __init__(self, upstream_port, clock=None, config=None):
        self.upstream_port = upstream_port
        self.clock = clock or (lambda: dt.datetime.now(ZONE))
        self.config = config
        self.changed = asyncio.Event()
        self.hours = Hours()
        if config is not None and config.exists():
            saved = json.loads(config.read_text())
            core_keys = {'enabled', 'start', 'end', 'version'}
            allowed_keys = core_keys | {'jitter_minutes'}
            if not core_keys.issubset(saved) or not set(saved).issubset(allowed_keys):
                raise ValueError('Incomplete relay schedule')
            saved.setdefault('jitter_minutes', JITTER_MINUTES)
            self.hours = Hours(**saved)

    def update(self, data):
        core_keys = {'enabled', 'start', 'end', 'version'}
        allowed_keys = core_keys | {'jitter_minutes'}
        if not isinstance(data, dict) or not core_keys.issubset(data):
            raise ValueError('incomplete schedule')
        filtered = {k: data[k] for k in data if k in allowed_keys}
        filtered.setdefault('jitter_minutes', self.hours.jitter_minutes)
        proposed = Hours(**filtered)
        if proposed.version != self.hours.version:
            return {'error': '时间段已被其他管理员修改，请重新读取后再保存'}
        new = replace(proposed, version=self.hours.version + 1)
        tmp = self.config.with_suffix('.tmp')
        with tmp.open('w') as f:
            json.dump(new.to_storage(), f)
            f.flush()
            os.fsync(f.fileno())
        tmp.replace(self.config)
        self.hours = new
        self.changed.set()
        self.changed = asyncio.Event()
        logging.info('Updated relay schedule')
        return new.to_reply(self.clock())

    async def control(self, reader, writer):
        # Only the CPR process can connect via this private systemd socket.
        try:
            try:
                line = await asyncio.wait_for(reader.readline(), 2)
                data = json.loads(line)
                if data == 'read':
                    reply = self.hours.to_reply(self.clock())
                elif isinstance(data, dict):
                    reply = self.update(data)
                else:
                    raise ValueError('invalid operation')
            except (ValueError, TypeError, asyncio.TimeoutError):
                reply = {'error': '请填写有效的暂停与恢复时间（HH:MM），且两端间隔须大于 1 小时'}
            except OSError:
                logging.exception('Cannot persist relay schedule')
                reply = {'error': '保存失败，现有时间段未更改'}
            writer.write(json.dumps(reply).encode() + b'\n')
            await writer.drain()
        finally:
            writer.close()

    async def deny(self, writer, hours):
        now = self.clock()
        interval = hours.active_pause_interval(now)
        retry = max(1, math.ceil((interval[1] - now.astimezone(ZONE)).total_seconds())) if interval is not None else 1
        err = hours.error_at(now)
        body = json.dumps({'error': err}, ensure_ascii=False).encode('utf-8')
        headers = (
            'HTTP/1.1 403 Forbidden\r\n'
            'Content-Type: application/json; charset=utf-8\r\n'
            f'Content-Length: {len(body)}\r\n'
            'Cache-Control: no-store\r\n'
            f'Retry-After: {retry}\r\n'
            'X-CPR-Restriction-Timezone: Asia/Shanghai\r\n'
            'Connection: close\r\n\r\n'
        ).encode('ascii')
        writer.write(headers + body)
        await writer.drain()
        if interval is not None:
            logging.info(
                'API request denied during %s-%s (base %s-%s) Asia/Shanghai',
                interval[0].strftime('%H:%M'), interval[1].strftime('%H:%M'), hours.start, hours.end,
            )
        else:
            logging.info('API request denied during %s-%s Asia/Shanghai', hours.start, hours.end)

    async def wait_for_cutoff(self):
        while True:
            now = self.clock()
            hours = self.hours
            if hours.restricted(now):
                return hours
            if not hours.enabled:
                await self.changed.wait()
                continue
            next_start, _ = hours.next_pause_interval(now)
            remaining = (next_start - now.astimezone(ZONE)).total_seconds()
            with contextlib.suppress(asyncio.TimeoutError):
                await asyncio.wait_for(self.changed.wait(), max(0.001, min(remaining, 30)))

    @staticmethod
    async def copy_bytes(reader, writer):
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
        if writer.can_write_eof():
            with contextlib.suppress(OSError):
                writer.write_eof()

    @staticmethod
    async def copy_websocket(reader, writer):
        while True:
            head = await reader.readexactly(2)
            size = head[1] & 127
            if size == 126:
                extra = await reader.readexactly(2)
                head += extra
                size = struct.unpack('!H', extra)[0]
            elif size == 127:
                extra = await reader.readexactly(8)
                head += extra
                size = struct.unpack('!Q', extra)[0]
            if size > MAX_FRAME_BYTES:
                raise ValueError('Upstream WebSocket frame exceeds CPR message limit')
            if head[1] & 128:
                head += await reader.readexactly(4)
            payload = await reader.readexactly(size)
            # Queue a complete frame before yielding so cutoff notices stay aligned.
            writer.write(head + payload)
            await writer.drain()
            if head[0] & 15 == 8:
                return

    @staticmethod
    async def copy_chunks(reader, writer):
        while True:
            line = await reader.readuntil(b'\r\n')
            size = int(line.split(b';', 1)[0].strip(), 16)
            if size > MAX_FRAME_BYTES:
                raise ValueError('Upstream HTTP chunk exceeds supported body limit')
            if size == 0:
                trailer = bytearray(line)
                while True:
                    entry = await reader.readuntil(b'\r\n')
                    trailer.extend(entry)
                    if entry == b'\r\n':
                        break
                writer.write(trailer)
                await writer.drain()
                return
            data = await reader.readexactly(size + 2)
            if data[-2:] != b'\r\n':
                raise ValueError('Invalid upstream chunk terminator')
            writer.write(line + data)
            await writer.drain()

    async def handle(self, reader, writer):
        upstream_writer = None
        tasks = []
        response_started = False
        websocket = False
        event_stream = False
        chunked = False
        try:
            request_head = await asyncio.wait_for(reader.readuntil(b'\r\n\r\n'), 20)
            if self.hours.restricted(self.clock()):
                await self.deny(writer, self.hours)
                writer.write_eof()

                async def discard_body():
                    while await reader.read(65536):
                        pass

                with contextlib.suppress(asyncio.TimeoutError, ConnectionError):
                    await asyncio.wait_for(discard_body(), 2)
                return
            upstream_reader, upstream_writer = await asyncio.wait_for(
                asyncio.open_connection('127.0.0.1', self.upstream_port, limit=65536), 10)
            upstream_writer.write(request_head)
            await upstream_writer.drain()

            async def send_request():
                try:
                    await self.copy_bytes(reader, upstream_writer)
                except (ConnectionError, OSError):
                    upstream_writer.close()

            async def send_response():
                nonlocal response_started, websocket, event_stream, chunked
                head = await upstream_reader.readuntil(b'\r\n\r\n')
                lines = head.decode('latin1').split('\r\n')
                headers = dict(line.split(':', 1) for line in lines[1:] if ':' in line)
                headers = {k.lower().strip(): v.strip().lower() for k, v in headers.items()}
                websocket = lines[0].split()[1] == '101'
                event_stream = 'text/event-stream' in headers.get('content-type', '')
                event_stream = event_stream and not headers.get('content-encoding')
                chunked = 'chunked' in headers.get('transfer-encoding', '')
                if self.hours.restricted(self.clock()):
                    await self.deny(writer, self.hours)
                    response_started = True
                    return
                response_started = True
                writer.write(head)
                await writer.drain()
                if websocket:
                    await self.copy_websocket(upstream_reader, writer)
                elif event_stream and chunked:
                    await self.copy_chunks(upstream_reader, writer)
                else:
                    await self.copy_bytes(upstream_reader, writer)

            request_task = asyncio.create_task(send_request())
            response_task = asyncio.create_task(send_response())
            cutoff_task = asyncio.create_task(self.wait_for_cutoff())
            tasks = [request_task, response_task, cutoff_task]
            done, _ = await asyncio.wait([response_task, cutoff_task], return_when=asyncio.FIRST_COMPLETED)
            cutoff = cutoff_task in done and response_task not in done
            if cutoff:
                hours = cutoff_task.result()
                for task in [request_task, response_task]:
                    task.cancel()
                await asyncio.gather(request_task, response_task, return_exceptions=True)
                now = self.clock()
                interval = hours.active_pause_interval(now)
                eff_start = interval[0].strftime('%H:%M') if interval else hours.start
                eff_end = interval[1].strftime('%H:%M') if interval else hours.end
                error = hours.error_at(now)
                event = {'type': 'error', 'error': error, 'message': error['message'], 'code': error['code']}
                payload = json.dumps(event, ensure_ascii=False).encode('utf-8')
                if not response_started:
                    await self.deny(writer, hours)
                elif websocket:
                    writer.write(ws_frame(payload))
                    reason = f'API unavailable until {eff_end} Asia/Shanghai'.encode()
                    writer.write(ws_frame(struct.pack('!H', 1008) + reason, opcode=8))
                    await writer.drain()
                elif event_stream:
                    data = b'event: error\ndata: ' + payload + b'\n\n'
                    if chunked:
                        data = f'{len(data):x}\r\n'.encode() + data + b'\r\n0\r\n\r\n'
                    writer.write(data)
                    await writer.drain()
                logging.info('Active API connection closed at cutoff %s (base %s) Asia/Shanghai', eff_start, hours.start)
            else:
                await response_task
        except (asyncio.IncompleteReadError, ConnectionError, OSError, asyncio.TimeoutError):
            pass
        except Exception:
            logging.exception('CPR hours gateway connection error')
        finally:
            for task in tasks:
                task.cancel()
            if tasks:
                await asyncio.gather(*tasks, return_exceptions=True)
            for connection in [upstream_writer, writer]:
                if connection is not None:
                    connection.close()
                    with contextlib.suppress(Exception):
                        await asyncio.wait_for(connection.wait_closed(), 3)


async def main():
    listen_port = int(os.environ['CPR_LISTEN_PORT'])
    upstream_port = int(os.environ['CPR_UPSTREAM_PORT'])
    if not (0 < listen_port <= 65535 and 0 < upstream_port <= 65535 and listen_port != upstream_port):
        raise ValueError('Set distinct listen and upstream ports in the range 1..65535')
    gateway = Gateway(upstream_port, config=Path(os.environ['STATE_DIRECTORY']) / 'hours.json')
    if os.environ.get('LISTEN_PID') != str(os.getpid()) or os.environ.get('LISTEN_FDS') != '1':
        raise RuntimeError('Missing private control socket')
    control = await asyncio.start_unix_server(gateway.control, sock=socket.socket(fileno=3), limit=1024)
    server = await asyncio.start_server(gateway.handle, '127.0.0.1', listen_port, limit=65536)
    logging.info('CPR API hours gateway listening on loopback port %s', listen_port)
    async with server, control:
        await server.serve_forever()


if __name__ == '__main__':
    logging.basicConfig(level=logging.INFO, format='%(asctime)s %(levelname)s %(message)s')
    asyncio.run(main())
