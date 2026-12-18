"""Fixed-destination TCP forwarding. TLS stays end-to-end."""
import asyncio
import ipaddress
import os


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
    host = os.environ["HDM_TARGET"]
    if host != "host.docker.internal":
        host = str(ipaddress.IPv4Address(host))
    servers = []
    for name in ("PG", "S3"):
        port = int(os.environ["HDM_" + name + "_PORT"])
        target = (host, int(os.getenv("HDM_" + name + "_UPSTREAM", port)))
        server = await asyncio.start_server(
            lambda r, w, dest=target: bridge(r, w, dest),
            os.environ["HDM_BIND"], port)
        servers.append(server)
    await asyncio.gather(*(s.serve_forever() for s in servers))


if __name__ == "__main__":
    asyncio.run(main())
