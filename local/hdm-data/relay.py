"""Fixed-destination TCP forwarding. TLS stays end-to-end."""
import asyncio
import ipaddress
import os
import socket
from concurrent.futures import ThreadPoolExecutor


def bind_address():
    # The host-side loopback relay supplies an explicit bind address.
    if "HDM_BIND" in os.environ:
        return str(ipaddress.IPv4Address(os.environ["HDM_BIND"]))
    subnet = ipaddress.IPv4Network(os.environ["HDM_DATA_SUBNET"])
    addresses = socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET)
    matches = {entry[4][0] for entry in addresses
               if ipaddress.IPv4Address(entry[4][0]) in subnet}
    if len(matches) != 1:
        raise RuntimeError("Expected exactly one address on the HDM data network")
    return matches.pop()


async def copy(reader, writer):
    while block := await reader.read(65536):
        writer.write(block)
        await writer.drain()


async def bridge(reader, writer, target, allowed=None):
    upstream = None
    tasks = []
    try:
        if allowed and writer.get_extra_info("peername")[0] != allowed:
            return
        remote, upstream = await asyncio.wait_for(asyncio.open_connection(*target), 6)
        tasks = [asyncio.create_task(copy(reader, upstream)),
                 asyncio.create_task(copy(remote, writer))]
        await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
    except (OSError, asyncio.TimeoutError):
        print("Data upstream unavailable", flush=True)
    finally:
        for task in tasks:
            task.cancel()
        writer.close()
        if upstream:
            upstream.close()
        await asyncio.gather(*tasks, return_exceptions=True)


async def main():
    # Bound concurrent DNS lookups below the container's PID limit.
    asyncio.get_running_loop().set_default_executor(ThreadPoolExecutor(max_workers=4))
    bind = bind_address()
    host = os.environ["HDM_TARGET"]
    if host != "host.docker.internal":
        host = str(ipaddress.IPv4Address(host))
    servers = []
    for name in ("PG", "S3"):
        port = int(os.environ["HDM_" + name + "_PORT"])
        target = (host, int(os.getenv("HDM_" + name + "_UPSTREAM", port)))
        server = await asyncio.start_server(
            lambda r, w, dest=target: bridge(r, w, dest),
            bind, port)
        servers.append(server)
    await asyncio.gather(*(s.serve_forever() for s in servers))


if __name__ == "__main__":
    asyncio.run(main())
