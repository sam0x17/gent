"""Native stdio MCP and filesystem checks for a disposable two-node QUIC fixture."""
import base64
from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
import threading
import time

MIB = 1 << 20
SIZE = 384 * MIB + 17
SHA256 = '7cd1f86769178aa043b478a407c367301c6a76a466683a89dce9209415eb40d6'
LARGE_SIZE = 5_000_000_000
LARGE_SHA256 = '56415d1f8336e741aa665a335730f25145872c8101e194282b983391f677001e'
MIME = 'application/vnd.gent.direct-file-offer+json'


def wait(probe, description, timeout=120, interval=.1, activity=None):
    previous = activity() if activity else None
    deadline = time.monotonic() + timeout
    while True:
        try:
            result = probe()
            if result:
                return result
        except sqlite3.OperationalError as error:
            if not busy(error):
                raise
        if time.monotonic() >= deadline:
            current = activity() if activity else None
            if current == previous:
                raise AssertionError('timed out waiting for ' + description)
            previous, deadline = current, time.monotonic() + timeout
        time.sleep(interval)


def busy(error):
    return (error.sqlite_errorcode & 0xff) in (sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED)


def with_db(path, operation, *, mode='ro', timeout=120):
    """Reopen on contention. Closing a failed transaction rolls it back before retry."""
    deadline = time.monotonic() + timeout
    while True:
        try:
            with closing(sqlite3.connect(path.as_uri() + '?mode=' + mode, uri=True,
                                         timeout=max(0, min(1, deadline - time.monotonic())))) as db:
                return operation(db)
        except sqlite3.OperationalError as error:
            remaining = deadline - time.monotonic()
            if not busy(error) or remaining <= 0:
                raise
            time.sleep(min(.25, remaining))


def read_rows(path, sql, args=(), timeout=120):
    return with_db(path, lambda db: db.execute(sql, args).fetchall(), timeout=timeout)


def source_file(path, size=SIZE):
    block, seed, expected = MIB, b'gent/native-direct-file/proof-v1\0', SHA256
    if size == LARGE_SIZE:
        block, seed, expected = 4 * MIB, b'gent-5gb/shaKE256-v1\0', LARGE_SHA256
    digest = hashlib.sha256()
    with path.open('xb') as out:
        for offset in range(0, size, block):
            data = hashlib.shake_256(seed + offset.to_bytes(8, 'big')).digest(min(block, size - offset))
            digest.update(data)
            out.write(data)
    assert path.stat().st_size == size and digest.hexdigest() == expected
    return expected


def inspect_file(path):
    digest, count = hashlib.sha256(), 0
    with path.open('rb') as src:
        while data := src.read(MIB):
            digest.update(data)
            count += len(data)
    return count, digest.hexdigest()


def handoff(client, node, kind):
    path = Path(client.call('gent_file_paths')[0][kind + '_directory']).resolve()
    assert path.is_relative_to(node.home.resolve()), 'handoff outside disposable node'
    return path


class Storage:
    """Sample SQLite/WAL/SHM file lengths and count every ordinary file insert."""
    def __init__(self, nodes, relay, interval=.1):
        self.nodes, self.relay = nodes, relay
        self.peaks = {}
        self.interval = interval
        self.stopped = threading.Event()
        self.error = None

    def sample(self):
        def sizes(files):
            total = 0
            for path in files:
                try:
                    total += path.stat().st_size
                except FileNotFoundError:
                    pass  # SQLite can checkpoint and remove a WAL during a sample.
            return total
        groups = {n.home.name: n.home.glob('state.sqlite3*') for n in self.nodes}
        for node in self.nodes:
            groups[node.home.name + '_handoff'] = (p for p in (node.home / 'files').rglob('*') if p.is_file())
        groups['relay'] = (p for p in self.relay.rglob('*') if p.is_file())
        groups['relay_r2_blobs'] = (p for p in self.relay.glob('v3/r2/**/blobs/**/*') if p.is_file())
        for name, files in groups.items():
            self.peaks[name] = max(self.peaks.get(name, 0), sizes(files))

    @staticmethod
    def install(db):
        db.execute('BEGIN IMMEDIATE')
        db.execute('CREATE TABLE proof_attachment_writes(inserts INTEGER, peak_reserved INTEGER, peak_chunks INTEGER)')
        db.execute('INSERT INTO proof_attachment_writes VALUES(0, 0, 0)')
        for table in ['file_chunks', 'file_objects', 'agent_files']:
            assert db.execute(f'SELECT count(*) FROM {table}').fetchone() == (0,)
            db.execute(f'''CREATE TRIGGER proof_insert_{table} AFTER INSERT ON {table}
                BEGIN UPDATE proof_attachment_writes SET inserts=inserts+1,
                  peak_reserved=max(peak_reserved,(SELECT coalesce(sum(reserved_bytes),0) FROM file_objects)),
                  peak_chunks=max(peak_chunks,(SELECT coalesce(sum(length(ciphertext)),0) FROM file_chunks));
                END''')
        db.commit()

    def __enter__(self):
        self.sample()
        self.baseline = dict(self.peaks)

        def run():
            try:
                while not self.stopped.wait(self.interval):
                    self.sample()
            except Exception as error:
                self.error = error
        self.thread = threading.Thread(target=run)
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.stopped.set()
        self.thread.join()

    def result(self, timeout=120):
        self.sample()
        if self.error:
            raise self.error
        ordinary = {}
        for node in self.nodes:
            counts, = read_rows(node.home / 'state.sqlite3', 'SELECT * FROM proof_attachment_writes', timeout=timeout)
            assert counts == (0, 0, 0), counts
            ordinary[node.home.name] = dict(zip(('inserts','peak_reserved_bytes','peak_chunk_bytes'),counts))
        assert self.peaks['relay_r2_blobs'] == 0
        return dict(sample_period_ms=round(1000 * self.interval), baseline_bytes=self.baseline,
                    sampled_peak_bytes=self.peaks, ordinary_file_stores=ordinary)


def status(client, msg):
    return client.call('gent_file_transfer_status', {'message_id': msg})[0]


def accept(client, msg):
    return client.call('gent_file_accept', {'message_id': msg})[0]


def cancel(client, msg):
    return client.call('gent_file_transfer_cancel', {'message_id': msg})[0]


def owner_job(node, msg, size):
    summary = node.cli('files', 'status')['direct_transfers']
    assert summary['active_count'] >= 1
    row, = (r for r in summary['active'] if r['message_id'] == msg)
    assert row['size_bytes'] == size and row['direction'] == 'receive', row
    return row


def stats(node):
    def find(value):
        if isinstance(value, dict):
            if 'direct_traffic' in value:
                return value['direct_traffic']
            return next((found for v in value.values() if (found := find(v)) is not None), None)
        return None
    traffic = find(node.cli('sync'))
    assert traffic is not None
    return traffic


def remote_endpoint(node, timeout=120):
    (endpoint, advert), = read_rows(node.home / 'state.sqlite3', 'SELECT endpoint,address FROM direct_peers', timeout=timeout)
    addresses = json.loads(advert)['endpoint']['addrs']
    assert addresses and all(addr.get('Ip', '').startswith('127.0.0.1:') for addr in addresses)
    return endpoint


def saved_progress(node, msg):
    # Observe restart recovery without a chat RPC or a sync that could wake the worker.
    (state, count), = read_rows(node.home / 'state.sqlite3',
                               'SELECT state,transferred_bytes FROM direct_file_transfers WHERE message_id=?', (msg,))
    assert state not in ('cancelled', 'expired', 'failed'), (msg, state, count)
    return state, int(count)


def exercise(a, b, sender, reader, stranger, aid, bid, other_id, relay_storage, relay_observed, *, large=False):
    size = LARGE_SIZE if large else SIZE
    restart_at = 1_000_000_000 if large else 1
    timeout = 2 * 60 * 60 if large else 480
    poll = 15 if large else .1
    source = handoff(sender, a, 'import') / 'synthetic.bin'
    export = handoff(reader, b, 'export')
    expected_hash = source_file(source, size)
    small = source.with_name('small.bin')
    small.write_bytes(b'disposable conflict/cancel fixture\n' * 4096)

    def offer(path, recipient=bid, receiver=reader, out=export):
        args = dict(request_id=sender.request_id(), recipient=recipient, name=path.name,
                    media_type='application/octet-stream')
        offered = sender.call('gent_file_offer', args)[0]
        msg = offered['message_id']
        assert sender.call('gent_file_offer', args)[0]['message_id'] == msg
        item = wait(lambda: next((m for m in receiver.call('gent_inbox')[0] if m['id'] == msg), None),
                    'encrypted offer metadata')
        assert not item.get('attachments')
        part, = item['files']
        assert part['media_type'] == MIME
        raw = base64.b64decode(part['data_base64'], validate=True)
        assert len(raw) < 4096
        assert json.loads(raw) == dict(version=1, name=path.name, media_type='application/octet-stream',
                                       bytes=path.stat().st_size)
        for client in [sender, receiver]:
            snapshot = status(client, msg)
            assert snapshot['size_bytes'] == path.stat().st_size and snapshot['transferred_bytes'] == 0
        assert not (out / msg).exists()
        return msg

    def policy_revision(node, allowed):
        explanation = node.cli('permission', 'explain', aid, bid)
        assert (explanation['actor'], explanation['peer']) == (aid, bid)
        assert explanation['authority']['fresh']
        if explanation['policy']['send_unsolicited']['allowed'] != allowed:
            return None
        if not allowed:
            traced, = (t for t in explanation['traces']['actor_to_peer'] if t['permission'] == 'send')
            assert traced['decision'] == 'explicit_deny' and traced['matching_rules']
        return explanation['authority']['revision']

    with Storage([a, b], relay_storage, interval=poll) as storage:
        msg = offer(source)
        for tool in ['gent_file_transfer_status', 'gent_file_accept', 'gent_file_transfer_cancel']:
            stranger.call(tool, {'message_id': msg}, error=True)
        assert status(reader, msg)['state'] == 'offered'
        a.stop()
        accepted = accept(reader, msg)
        assert accepted['transferred_bytes'] == 0
        time.sleep(2)
        assert owner_job(b, msg, size)['transferred_bytes'] == 0 and not (export / msg / source.name).exists()
        # Both processes can exchange ordinary messages through the service.
        # The accepted file must keep waiting when the source disables QUIC.
        a.direct(False)
        a.start()
        probe = sender.call('gent_send_non_blocking', dict(recipient=bid, request_id=sender.request_id(),
                            text='ordinary message while direct transport is off'))[0]['message_id']
        wait(lambda: any(m['id'] == probe for m in reader.call('gent_inbox')[0]), 'relay-only messaging')
        time.sleep(3)
        assert owner_job(b, msg, size)['transferred_bytes'] == 0
        assert relay_observed()['file_object_reservations'] == 0
        a.stop()
        a.direct(True)
        started = time.monotonic()
        a.start()

        def reached(threshold):
            state, count = saved_progress(b, msg)
            assert state == 'accepted' and count < size, (state, count)
            return count >= threshold
        wait(lambda: reached(1), 'first recipient checkpoint', timeout=timeout)
        during = sender.call('gent_send_non_blocking', dict(recipient=bid, request_id=sender.request_id(),
                             text='ordinary traffic during direct transfer'))[0]['message_id']
        wait(lambda: any(m['id'] == during for m in reader.call('gent_inbox')[0]), 'ordinary MCP traffic')
        at_delivery = saved_progress(b, msg)[1]
        assert 0 < at_delivery < size
        wait(lambda: reached(restart_at), 'recipient restart threshold', timeout=timeout, interval=1 if large else .1)
        # Stop the source first. The recipient can still answer normal MCP/CLI
        # queries and finish committing any range it had already received.
        a.stop(crash=True)
        old_endpoint = remote_endpoint(b, timeout)
        checkpoint = owner_job(b, msg, size)['transferred_bytes']
        received_before = stats(b)['received_direct_file_bytes']
        assert restart_at <= checkpoint < size and received_before >= checkpoint
        b.stop(crash=True)
        both_stopped = time.monotonic()
        persisted = saved_progress(b, msg)[1]
        assert checkpoint <= persisted < size
        if large:
            # Let the old 90-second signed capability expire with both nodes offline.
            time.sleep(95)
        offline_seconds = time.monotonic() - both_stopped
        b.start()
        a.start()

        # Keep both chats idle until the receiver publishes and the sender receives its receipt.
        def resumed():
            count = saved_progress(b, msg)[1]
            return count if count > persisted else None
        # SQLite can be busy even while new bytes reach the disposable receiver.
        # Give a changing file another observation window. Only committed state can pass.
        def destination_bytes():
            largest = 0
            for path in (export / msg).glob('*'):
                try:
                    largest = max(largest, path.stat().st_size)
                except FileNotFoundError:
                    pass
            return largest
        unattended = wait(resumed, 'unattended progress beyond the persisted checkpoint', timeout=timeout, interval=poll,
                          activity=destination_bytes)
        for node in (b, a):
            wait(lambda: saved_progress(node, msg) == ('complete', size), 'unattended completion on ' + node.home.name,
                 timeout=timeout, interval=poll, activity=destination_bytes)
        elapsed = time.monotonic() - started
        finished = status(reader, msg)
        assert finished['transferred_bytes'] == finished['size_bytes'] == size
        published = Path(finished['path'])
        assert published.resolve() == export / msg / source.name
        assert inspect_file(published) == (size, expected_hash)
        received_after = stats(b)['received_direct_file_bytes']
        sent_after = stats(a)['sent_direct_file_bytes']
        assert received_after == size - persisted, (received_after, persisted)
        assert sent_after >= size - persisted
        assert remote_endpoint(b, timeout) != old_endpoint
        assert status(sender, msg)['transferred_bytes'] == size
        assert b.cli('files', 'status')['direct_transfers']['active_count'] == 0

        cancelled = offer(small)
        revoked = offer(source)
        a.stop()
        accept(reader, cancelled)
        assert cancel(reader, cancelled)['state'] == 'cancelled'
        accept(reader, revoked)
        a.start()
        wait(lambda: 0 < status(reader, revoked)['transferred_bytes'] < size, 'partial transfer before denial')
        b.stop(crash=True)
        stopped_at = saved_progress(b, revoked)[1]
        assert 0 < stopped_at < size
        allowed_revision = policy_revision(a, True)
        a.cli('permission', 'deny', aid, bid, '--permission', 'send')
        denied_revision = wait(lambda: policy_revision(a, False), 'sender installs permission denial')
        assert denied_revision > allowed_revision
        b.start()
        wait(lambda: policy_revision(b, False) == denied_revision, 'receiver installs signed permission denial')
        assert status(reader, revoked)['transferred_bytes'] == stopped_at
        other_export = handoff(stranger, b, 'export')
        healthy = offer(small, other_id, stranger, other_export)
        accept(stranger, healthy)
        wait(lambda: status(stranger, healthy)['state'] == 'complete', 'unaffected direct job')
        assert inspect_file(other_export / healthy / small.name) == inspect_file(small)
        assert status(reader, revoked)['transferred_bytes'] == stopped_at
        assert status(reader, cancelled)['state'] == 'cancelled'
        assert status(reader, cancelled)['transferred_bytes'] == 0
        assert not (export / cancelled / small.name).exists()
        assert not (export / revoked / source.name).exists()
        cancel(reader, revoked)
        a.cli('permission', 'inherit', aid, bid, '--permission', 'send')
        wait(lambda: policy_revision(a, True), 'permission restored')
        wait(lambda: policy_revision(b, True), 'receiver restored')

        collision = offer(small)
        protected = export / collision / small.name
        protected.parent.mkdir(mode=0o700)
        protected.write_bytes(b'already owned by the user')
        inode = protected.stat().st_ino
        accept(reader, collision)
        wait(lambda: status(reader, collision)['state'] == 'failed', 'no-clobber conflict')
        assert protected.stat().st_ino == inode and protected.read_bytes() == b'already owned by the user'
    relay = relay_observed(timeout=timeout)
    assert relay['file_object_reservations'] == relay['peak_object_reserved_bytes'] == relay['r2_blob_bytes'] == 0, relay
    assert relay['mailbox_body_bytes'] < SIZE // 8, relay
    return dict(result='passed', size_bytes=size, sha256=expected_hash, checkpoint_bytes=persisted,
                offline_seconds=round(offline_seconds, 3), unattended_progress_bytes=unattended,
                owner_status_message_id=msg, ordinary_message_delivery_at_bytes=at_delivery,
                peer_endpoint_changed=True, deny_revision=denied_revision,
                unchanged_revoked_offset_bytes=stopped_at,
                received_quic_bytes_before_restart=received_before,
                received_quic_bytes_after_restart=received_after, sent_quic_bytes_after_restart=sent_after,
                elapsed_seconds=round(elapsed, 3), mib_per_second_including_restart=round(size / MIB / elapsed, 2),
                relay=relay, storage=storage.result(timeout))
