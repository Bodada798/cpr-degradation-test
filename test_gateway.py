import asyncio
import datetime as dt
import json
import struct
import tempfile
import time
from pathlib import Path
from gateway import Gateway, Hours, JITTER_MINUTES, ZONE, daily_jitter_minutes, next_time, ws_frame

passed = []


async def open_gate(gateway):
    server = await asyncio.start_server(gateway.handle, '127.0.0.1', 0)
    return server, server.sockets[0].getsockname()[1]


async def read_frame(reader):
    head = await reader.readexactly(2)
    length = head[1] & 127
    if length == 126:
        length = struct.unpack('!H', await reader.readexactly(2))[0]
    elif length == 127:
        length = struct.unpack('!Q', await reader.readexactly(8))[0]
    return head[0] & 15, await reader.readexactly(length)


async def connect(port, upgrade=False):
    reader, writer = await asyncio.open_connection('127.0.0.1', port)
    headers = b'GET /v1/responses HTTP/1.1\r\nHost: test\r\n'
    if upgrade:
        headers += b'Connection: Upgrade\r\nUpgrade: websocket\r\n'
    writer.write(headers + b'\r\n')
    await writer.drain()
    return reader, writer


def clock_at(value, day='2026-11-16'):
    return dt.datetime.fromisoformat(f'{day}T{value}').replace(tzinfo=ZONE)


async def main():
    # 1. Exact (jitter=0) boundary compatibility
    fixed = Hours(enabled=True, start='01:00', end='07:00', version=1, jitter_minutes=0)
    for value, expected in [
        ('00:59:59.999999', False),
        ('01:00:00', True),
        ('06:59:59.999999', True),
        ('07:00:00', False),
        ('23:59:59', False),
    ]:
        assert fixed.restricted(clock_at(value)) == expected
    assert fixed.restricted(dt.datetime.fromisoformat('2026-11-15T17:00:00+00:00'))
    assert not fixed.restricted(dt.datetime.fromisoformat('2026-11-15T23:00:00+00:00'))
    assert next_time(clock_at('07:00:00'), fixed.start) == clock_at('01:00:00') + dt.timedelta(days=1)
    passed.append('Beijing fixed boundary and UTC conversion cases')

    # 2. Daily ±30 min deterministic jitter: varies across days, strictly within [-30, +30], consistent within a day
    jittered = Hours(enabled=True, start='01:00', end='07:00', version=1, jitter_minutes=JITTER_MINUTES)
    start_offsets = set()
    end_offsets = set()
    for i in range(1, 31):
        day = dt.date(2026, 12, i)
        so = daily_jitter_minutes(day.isoformat(), 'start', JITTER_MINUTES)
        eo = daily_jitter_minutes(day.isoformat(), 'end', JITTER_MINUTES)
        assert -30 <= so <= 30 and -30 <= eo <= 30
        start_offsets.add(so)
        end_offsets.add(eo)
        p_start, p_end = jittered.pause_interval_for_day(day)
        assert p_start == dt.datetime(2026, 12, i, 1, 0, tzinfo=ZONE) + dt.timedelta(minutes=so)
        assert p_end == dt.datetime(2026, 12, i, 7, 0, tzinfo=ZONE) + dt.timedelta(minutes=eo)
        assert not jittered.restricted(p_start - dt.timedelta(microseconds=1))
        assert jittered.restricted(p_start)
        assert jittered.restricted(p_end - dt.timedelta(microseconds=1))
        assert not jittered.restricted(p_end)
    assert len(start_offsets) > 10 and len(end_offsets) > 10
    passed.append('Daily ±30 min jitter varies per day and stays strictly bounded')

    # 3. Cross-midnight jitter when start is 00:15 and offset is negative (shifts into previous evening)
    cross = Hours(enabled=True, start='00:15', end='06:30', version=1, jitter_minutes=30)
    for i in range(1, 20):
        day = dt.date(2026, 12, i)
        p_start, p_end = cross.pause_interval_for_day(day)
        assert cross.restricted(p_start)
        assert not cross.restricted(p_start - dt.timedelta(seconds=1))
        assert cross.restricted(p_end - dt.timedelta(seconds=1))
        assert not cross.restricted(p_end)
    passed.append('Cross-midnight negative jitter handled cleanly')

    # 4. Private socket control, legacy hours.json compatibility, validation, stale edits, off switch, live cutoff
    with tempfile.TemporaryDirectory() as folder:
        config = Path(folder) / 'hours.json'
        # Simulate legacy 4-key hours.json written by previous gateway version
        config.write_text(json.dumps({'enabled': True, 'start': '01:00', 'end': '07:00', 'version': 4}))
        legacy_g = Gateway(1, lambda: clock_at('12:00:00'), config)
        assert legacy_g.hours.jitter_minutes == JITTER_MINUTES and legacy_g.hours.version == 4
        config.unlink()

        g = Gateway(1, lambda: clock_at('23:40:00'), config)
        path = folder + '/control.sock'

        async def control(data):
            reader, writer = await asyncio.open_unix_connection(path)
            writer.write(json.dumps(data).encode() + b'\n')
            result = json.loads(await reader.readline())
            writer.close()
            return result

        async with await asyncio.start_unix_server(g.control, path):
            original = await control('read')
            assert original['enabled'] is True and original['start'] == '01:00' and original['end'] == '07:00'
            assert original['version'] == 1 and original['jitter_minutes'] == 30
            assert 'effective_start' in original and 'effective_end' in original and 'effective_end_ms' in original
            for invalid in ['7:00', '07:00', '24:00', '01:60', '06:30', None]:
                assert 'error' in await control(dict(original, start=invalid))
            assert not config.exists()
            off = await control(dict(original, enabled=False))
            assert not g.hours.restricted(clock_at('03:00:00'))
            assert 'error' in await control(original)
            waiting = asyncio.create_task(g.wait_for_cutoff())
            await asyncio.sleep(0)
            # Pick a window where 23:40 is guaranteed restricted even with ±30m jitter (23:00..02:15)
            updated = await control(dict(off, enabled=True, start='23:00', end='02:15'))
            assert (await asyncio.wait_for(waiting, 1)).start == '23:00'
            assert updated == await control('read')
            assert Gateway(1, config=config).hours == g.hours
            server, port = await open_gate(g)
            async with server:
                reader, writer = await connect(port)
                reply = await asyncio.wait_for(reader.read(), 2)
                assert reply.startswith(b'HTTP/1.1 403')
                eff_end = g.hours.active_pause_interval(clock_at('23:40:00'))[1].strftime('%H:%M')
                assert eff_end.encode() in reply
                writer.close()
        passed.append('Private socket, legacy migration, validation, stale edits, off switch, live cutoff')

    # 5. Blocked HTTP / WS handshakes and 1 MiB POST
    p_start, p_end = jittered.pause_interval_for_day(dt.date(2026, 11, 16))
    current = [p_end - dt.timedelta(seconds=1)]
    gateway = Gateway(upstream_port=1, clock=lambda: current[0])
    server, port = await open_gate(gateway)
    async with server:
        for upgrade in [False, True]:
            reader, writer = await connect(port, upgrade)
            reply = await asyncio.wait_for(reader.read(), 2)
            assert reply.startswith(b'HTTP/1.1 403')
            assert json.loads(reply.split(b'\r\n\r\n', 1)[1])['error'] == jittered.error_at(current[0])
            assert b'Retry-After: 1\r\n' in reply
            writer.close()
    passed.append('Blocked HTTP and WS handshakes return concrete daily jittered Chinese JSON')

    current[0] = p_start
    gateway = Gateway(upstream_port=1, clock=lambda: current[0])
    server, port = await open_gate(gateway)
    async with server:
        reader, writer = await asyncio.open_connection('127.0.0.1', port)
        payload = b'x' * 1048576
        writer.write(b'POST /v1/responses HTTP/1.1\r\nHost: test\r\nContent-Length: 1048576\r\n\r\n' + payload)
        await writer.drain()
        reply = await asyncio.wait_for(reader.read(), 3)
        assert reply.startswith(b'HTTP/1.1 403')
        assert json.loads(reply.split(b'\r\n\r\n', 1)[1])['error'] == jittered.error_at(current[0])
        writer.close()
    passed.append('Blocked 1 MiB POST preserves complete JSON rejection')

    # 6. Exact recovery at jittered end and large HTTP relay
    body = bytes(range(256)) * 500
    incoming = b'utf8=\xe4\xb8\xad\xe6\x96\x87' * 8000
    received = []
    response = b'HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: ' + str(len(body)).encode() + b'\r\nConnection: close\r\n\r\n' + body

    async def http_backend(reader, writer):
        head = await reader.readuntil(b'\r\n\r\n')
        length = next((int(line.split(b':', 1)[1]) for line in head.split(b'\r\n') if line.lower().startswith(b'content-length:')), 0)
        received.append((head, await reader.readexactly(length)))
        writer.write(response)
        await writer.drain()
        writer.close()

    backend = await asyncio.start_server(http_backend, '127.0.0.1', 0)
    backend_port = backend.sockets[0].getsockname()[1]
    gateway = Gateway(backend_port, clock=lambda: current[0])
    server, port = await open_gate(gateway)
    async with backend, server:
        current[0] = p_end
        reader, writer = await asyncio.open_connection('127.0.0.1', port)
        head = b'POST /v1/responses?test=1 HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer fixture\r\nContent-Length: ' + str(len(incoming)).encode() + b'\r\nConnection: close\r\n\r\n'
        writer.write(head + incoming)
        await writer.drain()
        assert await asyncio.wait_for(reader.read(), 3) == response
        assert received == [(head, incoming)]
        writer.close()
    passed.append('Recovery at jittered end and byte-exact large HTTP relay')

    # 7. Streaming WebSocket and SSE cutoff at jittered pause start
    for mode in ['websocket', 'sse']:
        for cutoff in [False, True]:
            for partial in ([False, True] if cutoff else [False]):
                start_mono = time.monotonic()
                clock = (
                    (lambda sm=start_mono: (p_start - dt.timedelta(milliseconds=300)) + dt.timedelta(seconds=time.monotonic() - sm))
                    if cutoff
                    else (lambda: clock_at('12:00:00'))
                )
                expected_err = jittered.error_at(p_start)
                first_payload = b'first event'
                if mode == 'websocket':
                    head = b'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n'
                    first = ws_frame(first_payload)
                    rest = ws_frame(b'x' * 140000, opcode=2) + ws_frame(struct.pack('!H', 1000), opcode=8)
                else:
                    head = b'HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n'
                    first = f'{len(first_payload):x}\r\n'.encode() + first_payload + b'\r\n'
                    rest = b'0\r\nX-Test: passed\r\n\r\n'

                async def streaming_backend(reader, writer, head=head, first=first, rest=rest, partial=partial, cutoff=cutoff):
                    try:
                        await reader.readuntil(b'\r\n\r\n')
                        writer.write(head + (first[:4] if partial else first))
                        if not cutoff:
                            writer.write(rest)
                        await writer.drain()
                        if cutoff:
                            await reader.read()
                    finally:
                        writer.close()

                backend = await asyncio.start_server(streaming_backend, '127.0.0.1', 0)
                gateway = Gateway(backend.sockets[0].getsockname()[1], clock=clock)
                server, port = await open_gate(gateway)
                async with backend, server:
                    reader, writer = await connect(port, mode == 'websocket')
                    assert await asyncio.wait_for(reader.readuntil(b'\r\n\r\n'), 2) == head
                    if not cutoff:
                        assert await asyncio.wait_for(reader.read(), 3) == first + rest
                    elif mode == 'websocket':
                        if not partial:
                            assert await read_frame(reader) == (1, first_payload)
                        opcode, payload = await asyncio.wait_for(read_frame(reader), 2)
                        assert opcode == 1 and json.loads(payload)['error'] == expected_err
                        opcode, payload = await read_frame(reader)
                        assert opcode == 8 and struct.unpack('!H', payload[:2])[0] == 1008
                    else:
                        payload = await asyncio.wait_for(reader.read(), 2)
                        if not partial:
                            assert payload.startswith(first)
                            payload = payload[len(first):]
                        size_line, content = payload.split(b'\r\n', 1)
                        size = int(size_line, 16)
                        assert expected_err['message'].encode() in content[:size]
                        assert content[size:] == b'\r\n0\r\n\r\n'
                    writer.close()
                passed.append(f'{mode}: cutoff={cutoff}, partial-frame={partial}')
    print(json.dumps({'status': 'passed', 'checks': passed}, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    asyncio.run(main())
