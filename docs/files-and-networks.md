# Files and networks

## Keeping data

What a container writes to its own files goes when you remove it. To keep something, use a volume or one of your own
folders.

| | A volume | A folder of yours |
|---|---|---|
| You write | `-v orders:/var/lib/postgresql` | `-v "$PWD:/app"` |
| Where it is | inside the engine | where you put it |
| Good for | databases, installed packages | code you are editing |
| Speed on a Mac | full | slow when there are many small files |

A volume survives sleep, restarts and `docker rm`. A path alone (`-v /data`) makes a volume without a name, which goes
with a `--rm` container or with `docker rm -v`. `docker system prune` leaves it, with your data in it, and
`docker volume prune` takes it.

A volume can also be a folder of yours under a name:

```yaml
volumes:
  files:
    driver_opts: { type: none, o: bind, device: /Users/you/shop/files }
```

It is then that folder in every way, speed included, and on a Mac [no place for a database](#your-folders-on-a-mac). Make the folder first; removing the volume leaves the files.

The volume starts as the folder is. This differs from Docker, which fills an empty one with what the image has at that
path: the engine puts nothing of its own into a folder of yours. If the program needs those files, copy them once, or use a
volume without `driver_opts`, which is filled:

```sh
docker create --name once IMAGE
docker cp once:/path/in/the/image/. /Users/you/shop/files
docker rm once
```

Other driver options, such as NFS, are refused. Older engines took such options and kept the data inside the
engine all the same. A volume from then stays there: copy the data out, remove the volume and make it again to use the
folder. The engine names each such volume when it starts.

An engine of version 0.1.11 or older would not use the folder. So once you have made such a volume, going back to one with
`dzc install --previous` does not start it: it says that the data is a newer engine's. To go back, remove such volumes (your
folders stay), start the newer engine once more, and then go back.

If the engine's disk or a volume on it has gone missing, nothing is started on an empty one in its place: the message
names the file or the volume and says what to do.

`docker cp` and `docker commit` keep a file's owner, mode, time and what `setcap` gave it. As with Docker, its other extended
attributes (`user.*`) stay behind; a volume and an image keep them.

## Your folders on a Mac

- **Which ones.** Anything under `/Users`, `/Volumes`, `/tmp` and `/var/folders`. Other paths are refused with a message
  that names them. On Linux, any path.
- **Changes arrive.** When you save a file, a program in the container gets a normal Linux file event, so watchers and
  hot reload work without polling.
- **Owners.** Every file belongs to you, whichever user made it in the container, and looks to a container's user like
  its own. `chown` changes nothing: on files inside the folder it succeeds, on the mounted folder itself it is refused.
  `chmod` works.
- **Not for a database's data.** Database images usually begin with a `chown` of their data folder and so do not start
  with one of yours there. One that does start can be refused its own files under load. Keep a database in a named
  volume. A volume made with `driver_opts` and `device: /Users/…` is a folder of yours, not such a volume.
- **macOS may ask.** The first time a container reads your Desktop, Documents, Downloads or an external disk, macOS asks
  you whether `doze-vmm` may. The container waits until you answer, and can look stuck.
- **If the folder does not exist,** `-v` makes it and `--mount` refuses.
- **If you replace the folder** while the container runs (delete it and make it again, say), the container keeps the old,
  now empty one. Its log says so. Restart it.
- **If you delete the folder,** its container says so when it is started again. Other containers do not notice.
- **How many.** one virtual machine can be given about 2,200 different folders before it is started again, those of
  removed containers included. The limit is macOS's. A container that needs one more is refused and says so: stop the
  engine and start it again.
- **Names.** A Mac's disk usually takes `Readme` and `README` for one file, and so does a container that uses your
  folder.
- Mount propagation (`rshared`, `rslave`) is accepted and has no effect.

The virtual machine asks the Mac about each file it opens. With ten thousand small files that is about fifty times
slower than a volume, and the engine warns you when a folder is that large. Put the heavy part on a volume of its own:

```sh
docker run --rm -v "$PWD:/app" -v modules:/app/node_modules -w /app node:24 sh -c 'npm ci && npm test'
```

## Docker's socket in a container

Tools that manage containers from inside one, such as Traefik or Portainer, mount `/var/run/docker.sock`. They get this
engine:

```console
$ docker run --rm -v /var/run/docker.sock:/var/run/docker.sock docker:cli docker version --format '{{.Server.Version}}'
29.0.0-doze.0.1.13
```

A container with the socket can do whatever you can do with `docker`. On Linux that is as much as root.

## Ports

`-p 8088:80` opens port 8088 on every address of your computer, for others on your network too. `-p 127.0.0.1:8088:80`
opens it for you alone. UDP works (`-p 5353:53/udp`), and so does IPv6. On a Mac a port below 1024 needs no password if
you leave the address out: `-p 80:80` works, `-p 127.0.0.1:80:80` does not.

A port that is taken fails at once, and `dzc` says by whom:

```console
$ dzc run --rm -p 8089:80 nginx:alpine
error[DZ0712]: 0.0.0.0:8089 is taken already, by site
  fix: run it again with -p 8090:80
```

## Between containers

On a network that you make, containers find each other by name, and Compose makes one for each project. There, `db` is
`db:5432`, with the port inside the container and nothing published. As with Docker, names do not work on the default
network.

```sh
docker network create shop
docker run -d --network shop --name db -e POSTGRES_PASSWORD=app postgres:18
docker run --rm --network shop postgres:18 pg_isready -h db     # after a few seconds, when db has started
```

Containers on such a network [sleep and wake together](sleep.md#a-whole-project).

## From a container to your computer

`host.docker.internal` is your computer:

```console
$ docker run --rm alpine wget -qO- http://host.docker.internal:18999
from the Mac
```

On a Mac this reaches programs that listen only on `127.0.0.1` too, as most development servers do, over TCP and UDP. When
nothing listens there, the connection opens and is reset at once; it is not refused.

On Linux it reaches programs that listen on every address. Start yours on `0.0.0.0`.

## Names outside

On a Mac the engine asks macOS, so a container finds what your computer finds, names from a VPN included.

`docker run --dns 1.1.1.1` asks another server, which can be another container: give that one's address. The servers you
name are asked in order, and no other in their place, as with Docker. So such a container finds your computer's names, and
`.doze` names, only if one of those servers knows them. To keep them, name your computer too: the address of
`host.docker.internal`, usually `--dns 192.168.64.1`. The next one is asked only when a server does not answer, not when
it says that there is no such name. Container names on a network of your own, and `host.docker.internal`, work with any
`--dns`.

## `.doze` names

On a Mac, `web` is also at `http://web.containers.doze`, and a Compose service at
`http://<service>.<project>.containers.doze`. This needs a small helper that runs as root, so it is set up once and asks for
your password: `dzc install` offers it after the engine, and `dzc doctor` later. Nothing asks when there is no terminal.
With doze on the same Mac it is doze's helper, and there is nothing more to do.

Containers that run when you turn names on have theirs a moment later; none is restarted. `dzc uninstall` takes the helper
away, unless another program uses it. Homebrew does not know of it, so run `dzc uninstall` before `brew uninstall`.

See [Names and addresses](https://doze-dev.com/docs/idea/names/).
