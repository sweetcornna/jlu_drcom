#!/usr/bin/env python3
"""End-to-end test on Linux loopback. No campus connection or privileges needed."""
import hashlib
import pathlib
import socket
import subprocess
import sys
import tempfile
import time

SERVER = ("127.0.0.2", 61440)
CLIENT = ("127.0.0.1", 61440)
TOKEN = bytes(range(16))


def exercise(command, mode, modified=False):
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp, tempfile.TemporaryDirectory() as tmp:
        udp.bind(SERVER)
        udp.settimeout(5)
        path = pathlib.Path(tmp) / "test.conf"
        log = pathlib.Path(tmp) / "test.log"
        path.write_text(f"""server={SERVER[0]}
bind_ip=127.0.0.3
profile=generic
username=test_client
password=loopback_secret
host_ip=10.0.0.2
mac=0x000102030405
pppoe_flag=0x2a
keepalive1_mod={modified}
""", encoding="utf-8")
        args = [*command, "-m", mode, "-c", str(path), "-b", CLIENT[0], "-l", str(log), "-ve"]
        subprocess.run([*args, "--check"], check=True, capture_output=True)
        assert not log.exists()
        process = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

        def recv(size):
            packet, source = udp.recvfrom(4096)
            assert source == CLIENT and len(packet) == size, (source, len(packet), size)
            return packet

        def send(packet):
            udp.sendto(packet, CLIENT)

        def challenge(code):
            packet = recv(20)
            assert packet[:2] == bytes([1, code]) and packet[4] == 44
            send(b"\x02\xff\xff\xff" + b"junk")
            send(b"\x02" + packet[1:4] + b"seed")

        try:
            if mode == "dhcp":
                challenge(2)
                login = recv(330)
                assert login[:4] == bytes([3, 1, 0, 31])
                assert login[4:20] == hashlib.md5(b"\x03\x01seedloopback_secret").digest()
                send(b"\x04")  # truncated success
                send(b"\x4dnotice")
                start = time.monotonic()
                send(b"\x04" + bytes(22) + TOKEN)
                if modified:
                    assert recv(8) == bytes([7, 1, 8, 0, 1, 0, 0, 0])
                    send(b"\x07" + bytes(7) + b"\x00abc")
                heartbeat = recv(38 if modified else 42)
                assert time.monotonic() - start < 2, "blocked on optional login notice"
                assert heartbeat[0] == 255 and heartbeat[20:36] == TOKEN
                if modified:
                    assert heartbeat[8:20] == b"\x00abc\xc7\x2f\x31\x01\x7e\0\0\0"
                else:
                    assert heartbeat[1:17] == login[4:20]
                send(b"\x07")
            else:
                assert recv(8) == bytes([7, 0, 8, 0, 1, 0, 0, 0])
                send(b"\x07\x00")  # too short to contain the version
                send(bytes([7, 0, 16, 0, 2, 1, 0, 0]) + b"\x01abc" + b"\x0a\0\0\x02" + bytes(12) + b"\xdc\x02")
                login = recv(96)
                assert login[:5] == bytes([7, 1, 96, 0, 3]) and login[19] == 42
                h = hashlib.md5(b"\x01abc").digest()
                assert login[24:32] == bytes(h[i] for i in [2, 3, 8, 9, 5, 6, 13, 14])
                send(bytes([7, 1, 48, 0, 4]) + bytes(43))

            assert recv(40)[:8] == bytes([7, 0, 40, 0, 11, 1, 15, 39])
            send(bytes([7, 0, 16]))
            assert recv(40)[:8] == bytes([7, 1, 40, 0, 11, 1, 220, 2])
            send(bytes([7, 1, 40, 0, 11, 4]) + bytes(14))  # stale phase
            send(bytes([7, 1, 40, 0, 11, 2]) + bytes(10) + b"tail")
            third = recv(40)
            assert third[1] == 2 and third[5] == 3 and third[16:20] == b"tail"
            if mode == "dhcp":
                assert third[28:32] == bytes([10, 0, 0, 2])
            send(bytes([7, 2, 40, 0, 11, 4]))
            for _ in range(100):
                if "in loop." in log.read_text():
                    break
                time.sleep(.02)
            else:
                raise AssertionError("no keepalive confirmation")
            process.terminate()
            if mode == "dhcp":
                challenge(3)
                out = recv(80)
                assert out[:2] == bytes([6, 1]) and out[64:] == TOKEN
                send(b"\x04")
            output = process.communicate(timeout=5)[0].decode() + log.read_text()
            assert process.returncode == 0, output
            assert "loopback_secret" not in output and TOKEN.hex() not in output
            if mode == "dhcp":
                assert "Logged out" in output
            print(f"{mode} modified={modified} OK")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()


if __name__ == "__main__":
    exercise(sys.argv[1:], "dhcp")
    exercise(sys.argv[1:], "dhcp", True)
    exercise(sys.argv[1:], "pppoe")
