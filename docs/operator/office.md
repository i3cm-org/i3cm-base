# Online office in production

This page is for operators who run Collabora Online or ONLYOFFICE next to i3cm through the office
offers (`i3cm-server offers enable collabora|onlyoffice`). The settings, the proxy rules and the
office network are described in [configuration.md](configuration.md#online-office-offers); this page
covers running the command, choosing an edition, hardening, updates, the limits of the offers today
and what to check. An office run elsewhere (`offers external`) is not covered here: i3cm then
starts no office and no office proxy, and that office's operation is its operator's.

Statements marked **not verified** were taken from the vendor's documentation or source code, or
follow from the configuration, but were not reproduced on a running system. Vendor facts (editions,
support, release rhythm) are as the vendors published them at the beginning of December 2026: read
their pages before you decide.

Throughout this page `dc` stands for Compose with all files of the offer, run in the directory of
`compose.ui.yaml`:

```sh
dc() { docker compose -f compose.ui.yaml -f offers/office/collabora.yaml -f offers/office.local.yaml \
  --env-file offers/office.env --env-file offers/office.local.env "$@"; }
```

(`offers/office/onlyoffice.yaml` for ONLYOFFICE.) Always pass all of them, also to `config`, `ps` or
`restart`: without the `.local` files Compose would use the generated values only. If the instance
was started with a project name (`-p <project>`, as in the example at the top of
`compose.ui.yaml`, which uses `-p i3cm-ui`), add the same `-p <project>` to `dc` and to every
other `docker compose` command on this page: Compose finds the containers, the networks, the
volumes and the built image of an instance by its project name, and without `-p` takes the name of
the directory. This needs a
Docker Compose v2 that accepts `--env-file` more than once; which release is the oldest that does
was **not verified** (the project's live check also uses `!reset` and `!override`, which Compose
documents from 2.24 on).

`dc config` prints the resolved settings, for ONLYOFFICE with the secret `I3CM_OFFICE_JWT` in
clear (`JWT_SECRET`): do not paste its output into tickets or chats. Where this page only needs
the image, `dc config --images` prints the image names alone.

## Running `offers enable`

`offers enable` needs no database and starts nothing. It writes below `offers/` in the directory
given with `--dir` (default: the current directory), which must be the directory of
`compose.ui.yaml`: the overlays name their files relative to it. There are two ways to run it.

**With the binary on the host** (a build of your own, see [README.md](README.md#install)):

```sh
cd <directory of compose.ui.yaml>
i3cm-server offers enable collabora --public-url https://erp.example.org --office-url https://office.example.org
```

`offers enable collabora` calls `openssl` for the proof key; it must be installed.

**With the server image**, in a one-shot container that has the directory mounted. The image's
entrypoint is the server program itself, so the arguments start with `offers`; the image contains
`openssl`:

```sh
cd <directory of compose.ui.yaml>
docker compose -f compose.ui.yaml -p <project> run --rm --no-deps --user "$(id -u):$(id -g)" -v "$PWD":/work \
  server offers enable collabora --public-url https://erp.example.org --office-url https://office.example.org --dir /work
```

**Use the project name and the files of the instance:** the same `-p <project>` (leave it out only
if the instance was started without one) and the same `-f` and `--env-file` options as for the
instance, or at least the `-f` file that defines the service `server` the way the instance runs
it. Compose looks for the image of `server` under the project name. Under another project name it
finds none and builds a new one from the `build:` section of `compose.ui.yaml`, which is not the
image the instance runs and fails where the source tree is missing; with other files, `server`
may name another image.

The container must be of the kernel version you are going to run: `run` uses an image of the
service `server` that is already there for this project, also an older one, so after a new
release build or pull it first (`docker compose -f compose.ui.yaml -p <project> build server`).
`--user "$(id -u):$(id -g)"` makes the files yours. Without it the container runs as the image's
user (uid 10001), which usually cannot write into your directory; the command then ends with
`cannot create …` or, where `offers/` exists already (as in an upgrade), `cannot write …`. Files
written before the failing one stay as they were written, so repeat the command as the right
user. This invocation follows from the image's Dockerfile and the command's code; it was
**not run** for this page.

Who owns what afterwards depends on the user the command ran as:

| Run as | Generated files, `offers/office.env` (0600), `.local` files (0600) | Collabora proof key |
|---|---|---|
| you (host binary, or the container with `--user` as above) | yours | yours, mode 0644, in a directory of mode 0700 |
| root (`sudo` on the host, or `--user 0:0`) | root's: you edit the `.local` files with `sudo` | owner 1001:1001, mode 0600, in a directory of mode 0700 that is root's |

Both work; what the two key layouts mean is described under
[The Collabora proof key](#the-collabora-proof-key).

**Repeating it** (after every kernel upgrade, see [Updates](#updates)) takes the same URLs and the
same directory. The URLs of the last run are in `offers/office.env`:

```sh
grep -E '^I3CM_(PUBLIC|OFFICE)_URL=' offers/office.env
```

`I3CM_PUBLIC_URL` is the value of `--public-url`, `I3CM_OFFICE_URL` that of `--office-url`. Run it
as the same user as before: a run as another user may not be able to replace the files of the
first one.

## Whose file is whose

| File | Written by | On the next `offers enable` |
|---|---|---|
| `offers/office/<name>.yaml`, `offers/office/<name>.nginx.conf`, `offers/office/onlyoffice.local.json` | `offers enable` | written again |
| `offers/office.env` (addresses, host, bind, TLS, the WOPISrc patterns, the office network, the pinned `I3CM_OFFICE_TAG`, for ONLYOFFICE the secret `I3CM_OFFICE_JWT`; mode 0600) | `offers enable` | written again; the ONLYOFFICE secret is carried over |
| `offers/office/keys/proof_key` (Collabora) | `offers enable collabora`, once | kept |
| `offers/office.local.env`, `offers/office.local.yaml` | created once (mode 0600), then yours | never touched |

Everything you change goes into the two `.local` files. They come last on the Compose command line,
so their values win. An edit to a generated file is lost at the next `offers enable`, and you run
`offers enable` again after every kernel upgrade (see [Updates](#updates)).

## Collabora: CODE or a subscription

The offer starts the image `collabora/code`, the Collabora Online Development Edition (CODE).

| | CODE | Business, Enterprise (subscription) |
|---|---|---|
| Vendor's statement on production | "not recommended for production environments"; the Docker image is described as for testing | the editions meant for production |
| Releases | rolling; a new release series replaces the old one in the same image, so features change with it | long-term supported series with signed security updates |
| Support | community forum and issue tracker | support with agreed response times and a customer portal; Enterprise adds integration help and more |
| Size | no number stated | Business up to 99 users, Enterprise from 100 |
| Price | free | Business 3.00 € per user and month, net list price (50 users: 1,800 € a year); Enterprise on request (**not verified**, from https://www.collaboraonline.com/subscription/) |
| Image | `collabora/code` on Docker Hub | not `collabora/code`: built from the vendor's packages with a customer key, or obtained from the vendor |

The table repeats the vendor's statements (editions, user numbers, signed updates, support); none
of it was verified, and none of it follows from the offer.

What this gives you:

* **Development, test, demo:** CODE with the pinned tag.
* **Production:** a subscription is what the vendor supports. CODE in production is a decision the
  operator takes knowingly: you carry the updates yourself, there is no support, and a new series
  arrives whether you planned for it or not.
* A subscription image goes into `offers/office.local.yaml` (see [another image](#another-image)).

What is **not established**:

* whether the CODE image limits connections or open documents or shows a feedback dialog (the
  source has switches for these; the image was not examined for them). A welcome dialog it does
  show, see [Automated browser tests](#automated-browser-tests);
* how subscribers get a ready image, how often subscription images appear, what the support
  agreement contains and how subscribers are told about security fixes: clarify these with
  Collabora before ordering;
* whether Collabora saves open documents when its container is stopped;
* whether the CODE images are signed with the key in the vendor's repository (`cosign verify` was
  not tried).

According to the vendor's security policy, an advisory may be published up to 30 days after the
fix is released (**not verified**, like the table above: taken from the vendor's pages). If that
holds, waiting for advisories is too late: follow the releases. Our advice for CODE, derived from
that and not from experience with this setup: plan an update every two to four weeks and at once
for a fix rated high or critical; subscribe to the security advisories of the repository
`CollaboraOnline/online` and read the release notes of the series.

How often CODE releases appear: the vendor says "on average once a month"
(https://www.collaboraonline.com/code/, **not verified**). The 26.04 series was observed to release
about every two weeks (gaps of 3 to 24 days, June to November 2026). The advice above (every two to
four weeks) stands.

The CODE image is maintained in its newest series only. The last 25.04 tag is `25.04.10.3.1` of
30 May 2026: pinning an older series means no more security fixes. The vendor's `SECURITY.md` lists
26.04, 25.04 and 24.04 as maintained; that applies to the subscriptions, not to the CODE image
(**not verified**, from the tags on Docker Hub and the vendor's repository).

## Hardening

### What the offer already does

| Topic | Setting | Effect |
|---|---|---|
| WOPI host | `aliasgroup1` is the public URL of the instance | Collabora opens files of this host only (but see [the host pattern](#the-wopi-host-pattern-of-collabora)) |
| Proof key | `offers/office/keys/proof_key`, mounted read-only | Collabora signs every WOPI call; the kernel checks the signature (`I3CM_WOPI_PROOF=enforce`, the default) |
| TLS | `ssl.enable=false`, `ssl.termination` from the office URL's scheme | TLS ends at your proxy in front |
| Framing | Collabora: `frame-ancestors <public URL>`; ONLYOFFICE: `frame-ancestors 'self' <public URL>` | only the instance frames the office |
| Admin console (Collabora) | `admin_console.enable=false`, and `/browser/<version>/admin/` closed at the proxy | no console |
| Editor API (ONLYOFFICE) | JWT with the random secret `I3CM_OFFICE_JWT` | conversion and command calls need a signature, and the proxy does not pass them anyway |
| Network | the office has its own network and no published port | reachable through the web proxy only |
| Proxy | deny by default, only files of this instance as WOPISrc, the configured host and scheme instead of the client's | see [configuration.md](configuration.md#online-office-offers) |
| Logs of the proxy | no query string, for Collabora no document path, errors only when critical | no access token in the proxy's logs |
| Version | `I3CM_OFFICE_TAG` pinned, no fallback to `latest` | no silent update |
| Memory | `I3CM_OFFICE_MEMORY` (Collabora 2g, ONLYOFFICE 4g) | upper limit of the container |

### What you add

* **Real addresses.** `--public-url` and `--office-url` are the addresses the browser uses, both
  `https://` in production; no placeholder and no `localhost`. The office URL is an origin of its
  own (another host name, or another port).
* **The TLS proxy in front** forwards the office origin to the address in `I3CM_OFFICE_BIND`
  (`127.0.0.1:9980` for an `https://` office URL), passes WebSockets (`Upgrade`, `Connection`) and
  allows request bodies of 257 MiB, the limit of the office proxy. It must not log query strings
  for the office origin, and for Collabora not the path below `/cool/` either: the editing
  connection carries the access token there (Collabora 26.04 in the query of `/cool/ws`, the
  older form inside the document path). A session token is valid for up to 10 hours.
* **Port binding.** A plain `http://` office URL with a port other than 80 makes `offers enable`
  write `I3CM_OFFICE_BIND=<port>`: the office port is then published on **all addresses** of the
  host. That is meant for a test without a TLS proxy. Everywhere else set
  `I3CM_OFFICE_BIND=127.0.0.1:<port>` in `offers/office.local.env`.
* **Memory and processors.** Collabora's own guidance is about 10 concurrent users per processor
  thread, 50 MB of memory per user and 1 GB for the system (**not verified**, from the vendor's
  FAQ). By that formula the default `I3CM_OFFICE_MEMORY=2g` fits about 20 concurrent users; for
  40 users plan 4 threads and `3g`. Set `I3CM_OFFICE_MEMORY` in `offers/office.local.env`; a
  processor limit needs `offers/office.local.yaml` (see
  [options and limits](#further-collabora-options-and-a-processor-limit)).
* **Collabora's own log.** Leave `logging.level` at its default `warning`. According to the source
  of the 26.04 series, WOPI lines at that level carry a placeholder instead of the token, while
  `debug` and `trace` write request addresses unchanged (**not verified**; older series do not
  have the placeholder). Use `debug` or `trace` only briefly and delete the logs afterwards.
* **Macros and the admin console.** The overlay sets neither `security.enable_macros_execution`
  nor the variables `username` and `password`. According to Collabora's documentation macros are
  off by default and those two variables are the admin console's credentials (both **not
  verified**): leave all three unset.
* **Keep the secrets secret:** `offers/office.env` (mode 0600) and the proof key (see
  [The Collabora proof key](#the-collabora-proof-key)).

## Updates

The kernel pins the office version it was checked with: `offers enable` writes ONLYOFFICE
`10.0.0.1` or Collabora `26.04.6.2.1` into `I3CM_OFFICE_TAG` in `offers/office.env`. A newer office
version therefore comes either with a kernel release that pins it, or from you:

```sh
# offers/office.local.env
I3CM_OFFICE_TAG=26.04.6.2.1
```

A digest is stricter than a tag; it goes into `offers/office.local.yaml`
(`image: collabora/code@sha256:…`, see [another image](#another-image)). Never use `latest`.

Change the office and the kernel in separate steps, each followed by the checks.

**Updating the office** (on a test instance first, or in a maintenance window):

1. Read the release notes of the target version; defaults change between releases.
2. Set the tag in `offers/office.local.env`. `dc config --images` shows the image of the service
   `office` with the tag or digest you expect.
3. Ask users to save and close, then `dc up -d office`.
4. Run the [manual checks](#manual-checks).

The kernel reads the discovery at its start, then every 5 minutes (taking it over only when it
changed) and early after a failed proof, so an office update needs no restart of the kernel.

**Switching offers** (ONLYOFFICE to Collabora or back) keeps the discovery URL: the kernel notices
the other office within 5 minutes. `offers enable` says so; restart the server with the new office
(`dc up -d --force-recreate server`) so it reads the new discovery at once, otherwise sessions
opened in those minutes fail.

In this order:

1. Stop and remove the old office with the Compose command line of the old offer:
   `dc rm -s -v office`. Do this before `offers enable` of the new offer: afterwards the old command
   line no longer works (`offers/office.env` of Collabora has no `I3CM_OFFICE_JWT`, which the
   ONLYOFFICE overlay requires, so Compose stops with an error).
2. Run `offers enable <new>` with the same URLs.
3. Start with the new offer's command line (`up -d`), then restart the server as above.

`rm -s -v` also removes the **anonymous volumes** of that container. ONLYOFFICE creates several
(its data, logs, fonts); they are not removed by an `up` of another offer and stay behind otherwise.
To find leftovers later: `docker volume ls --filter dangling=true`, then `docker volume rm <name>`
for the ones you recognise. Never run `down -v` for the whole project: it also deletes the
database volume. Seen live when switching from ONLYOFFICE to Collabora and back; the volume
cleanup was **not verified** beyond that.

**Going back:** the office container keeps no state the instance needs (the Collabora proof key is
on the host). Set the old tag, `dc up -d office`, run the checks. Going back is only reasonable
within one release series and was **not tried**. Autosaves the kernel buffered but that were not
adopted are kept for 7 days.

**After a kernel upgrade** run `offers enable <name>` again with the same URLs (and the same
`--dir`). It writes the overlay, the proxy configuration and `offers/office.env` again, with the
office version that kernel release pins; the proof key, the ONLYOFFICE secret and your `.local`
files stay. If `offers/office.local.env` sets `I3CM_OFFICE_TAG`, yours still wins: decide whether to
keep it or to drop the line and follow the kernel's pin. If your `offers/office.local.yaml` copies
lines of the overlay (`extra_params`, see below), compare them with the new overlay. Then
`dc up -d` and the manual checks.

### Upgrading from 0.11.0

Three things changed for an instance that already runs an office offer of 0.11.0, and all three
need you before the first start of 0.11.1. This is the office part of the upgrade order in
[README.md](README.md#upgrades): steps 1 to 5 are the same steps there, and step 6 here
corresponds to steps 6 to 8 there.

* **The office version is pinned now.** The overlays of 0.11.0 took `latest` unless you had set
  `I3CM_OFFICE_TAG`; 0.11.1 writes ONLYOFFICE `10.0.0.1` or Collabora `26.04.6.2.1`. If your
  instance pulled a newer release as `latest`, the first start would silently move it to the
  pinned, **older** office. Going back between office versions was not tried.
* **The office network has a fixed subnet.** Compose does not change the existing network and
  refuses to start the proxy on it.
* **Your changes belong in the `.local` files,** and the Compose command line has two more files.

Steps:

1. **Before stopping, note the office image that runs:** with the command line of 0.11.0
   (and the `-p <project>` you started with, if any),
   `docker compose -f compose.ui.yaml -f offers/office/<name>.yaml --env-file offers/office.env images office`
   prints its tag and image id. If the tag is `latest`, find out which release that image is
   (the office's "About" dialog names it; **not verified**) and write it down.
2. **Stop everything and remove the old office network:** the same command line (project name
   included) with `down`.
   **Never add `-v`:** it would delete the volumes with the database, the modules and the files.
   `down` removes the containers and the networks of the project and keeps the volumes. (If you
   only stopped the containers, `docker network rm <project>_office` removes the network; it
   fails while a running container is attached.)
3. **Run `offers enable <name>`** of 0.11.1 (build or pull the new image first when you run it
   in a container, under the project name and with the `-f` files of the instance) with the URLs
   from the present `offers/office.env` and the same directory
   ([Running `offers enable`](#running-offers-enable)). It writes the new
   overlay, proxy configuration and `offers/office.env`, keeps the proof key and the ONLYOFFICE
   secret, and creates the two `.local` files.
4. **Move your changes** into `offers/office.local.env` (tag, memory, bind address, subnet) and
   `offers/office.local.yaml` (everything else). If the release you noted in step 1 is newer than
   the pin, set it as `I3CM_OFFICE_TAG` in `offers/office.local.env` now, before the first start.
   A fixed tag you had put into `offers/office.env` was overwritten in step 3: set it here too if
   you want to keep it.
5. **Start** with all files: `dc up -d` (the `dc` of this page). `dc config --images` shows the
   office image you expect.
6. Wait until the tenants answer, restart once more if the log asks for it, and compare the
   version (README.md, steps 6 to 8), then run the [manual checks](#manual-checks).

## Production checklist

- [ ] Edition chosen and written down: CODE knowingly, or a subscription with the image source
      settled with the vendor.
- [ ] `--public-url` and `--office-url` are the real `https://` addresses.
- [ ] Tag (or digest), memory and every other change are in `offers/office.local.env` and
      `offers/office.local.yaml`, none in a generated file.
- [ ] `dc config --images` shows the expected image for `office`, not `latest`.
- [ ] `I3CM_OFFICE_BIND` is a loopback address; the office container publishes no port.
- [ ] The TLS proxy passes WebSockets and 257 MiB bodies and logs neither query strings nor
      Collabora's document paths for the office origin.
- [ ] The office reaches the instance at exactly the `--public-url`, and the TLS proxy in front
      of the instance passes path and query of `/wopi/…` unchanged: the kernel checks the office's
      proof over the public URL followed by the path and query it received.
- [ ] The tenants that should edit have the module `office` activated.
- [ ] `offers/office.env` has mode 0600. `offers/office/keys` has mode 0700 and the proof key is
      readable for the office's user and for nobody who should not have it.
- [ ] `I3CM_WOPI_PROOF` is `enforce` (the default).
- [ ] Collabora: the WOPI host pattern is as strict as you need it (see below); log level
      `warning`; no admin console credentials.
- [ ] ONLYOFFICE: the log directory and the data directory are on local volumes with a short
      retention for the log; the log is not shipped anywhere.
- [ ] Memory (and processors) sized for the concurrent users.
- [ ] Someone follows the office's security advisories and releases; an update slot is planned.
- [ ] The manual checks pass, and the previous tag is noted for the way back.
- [ ] After every kernel upgrade: `offers enable` run again, copied overlay lines compared, checks
      repeated.

## Limits of the offers today

The offers have no setting of their own for the following; each has a workaround through the
operator files.

### Further Collabora options and a processor limit

There is no variable for additional `--o:` options or for a processor limit. Both go into
`offers/office.local.yaml`. The file as `offers enable` creates it ends with the placeholder line
`services: {}`: **replace that line** with your `services:` block, do not add a second `services:`
key. Compose replaces a scalar such as `extra_params` as a whole, so copy the overlay's value
completely and append your options to it:

```yaml
# offers/office.local.yaml
services:
  office:
    environment:
      extra_params: >-
        --o:ssl.enable=false --o:ssl.termination=${I3CM_OFFICE_TLS:-false}
        --o:net.content_security_policy=frame-ancestors\ ${I3CM_PUBLIC_URL}
        --o:admin_console.enable=false
        --o:<your option>=<value>
    deploy:
      resources:
        limits:
          cpus: "4"   # Compose's processor limit; not tried with this setup
```

The first three lines of `extra_params` are the overlay's (`offers/office/collabora.yaml`); the
fourth stands for yours (no comments inside the value: they would become part of it). **Your copy
does not follow the overlay:** when a kernel release changes that value, your file still carries the old one.
Compare after every `offers enable`. Options named in Collabora's configuration that may be useful
(**not verified** here, none of them was tried with this setup, so none is in the example):
`per_document.limit_virt_mem_mb`, `per_document.idle_timeout_secs`, `per_document.max_concurrency`,
`logging.anonymize.anonymize_user_data`.

### Another image

There is no variable for the image. A subscription build, a mirror or a digest goes into
`offers/office.local.yaml`:

```yaml
services:
  office:
    image: registry.example.com/collabora-online:26.04.6.2
```

`I3CM_OFFICE_TAG` must still be set (the overlay refuses to start without it); with your own `image`
line it no longer selects anything. The overlay's settings (environment, proof key mount, network)
assume the layout of `collabora/code`; whether a subscription image takes them unchanged is **not
verified**. If your image runs as another user than uid 1001, give the proof key to that user (see
below).

### The WOPI host pattern of Collabora

The overlay sets `aliasgroup1` to the public URL exactly as given to `offers enable`. Collabora
reads the host in it as a **regular expression** and compares a port only when one is written
(per Collabora's source; **not verified** live). Two consequences:

* a dot matches any character: `https://erp.example.org` also allows a host such as
  `erpXexample.org`;
* without a port, the host is accepted on every port.

The risk is limited by the rest of the setup: the office proxy passes only a WOPISrc that is exactly
a file of this instance (compared literally, with the dots escaped), and the kernel accepts only
calls with a valid session token and proof. The pattern matters as a second line when something
reaches Collabora without passing the proxy's check.

To close it, override the value in `offers/office.local.yaml` with escaped dots and the port:

```yaml
services:
  office:
    environment:
      aliasgroup1: 'https://erp\.example\.org:443'
```

This override is **not verified** with the pinned version: run the manual checks afterwards (open,
edit and save a document), and remove the line again if the editor no longer opens files.

### Rotating the Collabora proof key

There is no command for it. Rotate when the key may have leaked and when people with access to the
host leave. In a maintenance window, with documents closed:

1. Remove the old key: `rm offers/office/keys/proof_key`. With `sudo` when `offers enable` ran
   as root: the directory is then root's with mode 0700 and the key belongs to uid 1001.
2. Write a new one, either
   * by running `offers enable collabora` again with the same URLs: it creates the key when none is
     there, with the owner and mode described under [The Collabora proof key](#the-collabora-proof-key)
     (and writes the generated files again, as always), or
   * by hand: `openssl genrsa -traditional -out offers/office/keys/proof_key 2048`, then set owner
     and mode yourself. `openssl` creates the file with mode 0600 for your user, which Collabora
     cannot read: without the next step the office starts **without** a proof key.
3. Make the key readable for the office's user (same section).
4. `dc restart office`, then `dc restart server`. Without the kernel's restart, WOPI calls signed
   with the new key fail until the kernel has read the discovery again; it does so after a failed
   proof, at most once a minute.
5. Check that the discovery announces a key and that a document opens and saves (manual checks 3
   and 5).

According to its source, Collabora announces the current key also as the old one (**not
verified**), so there is no overlap in which both keys are valid.

### Seccomp profile

The overlay starts Collabora with the capability `MKNOD` and Docker's default seccomp profile. The
vendor ships a profile of its own (`cool-seccomp-profile.json`) and recommends it; the offer has
not adopted it, and it was not tried with this setup. If you try it, note that the vendor's README
shows the option without the `seccomp=` prefix; the form Docker understands is

```yaml
services:
  office:
    security_opt:
      - seccomp=/absolute/path/to/cool-seccomp-profile.json
```

Do not copy the README's form. Try it on a test instance and run the manual checks, with editing by
two users, before using it in production.

### Automated browser tests

Two things matter when a browser test drives an office of the offers; neither has a setting.

* **Collabora's welcome dialog.** On the first opening, CODE `26.04.6.2` shows a dialog that
  announces the new version (seen live). Until it is closed it takes the keyboard input, so text a
  test types does not reach the document. People close it and go on; a test has to close it
  first. Collabora's configuration names a switch (`--o:welcome.enable=false`, appended to `extra_params`
  as described under [options](#further-collabora-options-and-a-processor-limit)); whether it has an effect in
  the CODE image is **not verified**.
* **The access token in the browser console.** When a WebSocket connection is refused, Chromium
  writes the whole address into the browser console, and for Collabora that address contains the
  `access_token` (seen live with a refused `/cool/ws`). Neither the kernel nor the proxy can
  prevent what the browser logs. Test logs, traces and screenshots that record the console
  therefore count as secrets for as long as the token is valid (up to 10 hours): remove the token
  before storing or passing them on.

### Manual checks

There is no `offers check` command yet. Do these by hand after enabling, after every update of the
office and after every kernel upgrade:

1. **Image and port:** `dc config --images` shows the expected tag or digest for `office`. In
   the output of `dc config`, the port of `web` with `target: 9980` has `host_ip: 127.0.0.1`
   unless you want the port on all addresses; an entry without `host_ip` is published on every
   address of the host. (`dc config` prints published ports in this long form; on a running
   instance `dc port web 9980` prints the address directly. The exact output was **not verified**
   for this page.)
2. **Running:** `dc ps` shows `office`, `web` and `server` up.
3. **Discovery and proof key.** From outside, the discovery is closed; read it where the kernel
   reads it, on the proxy's unpublished port:

   ```sh
   dc exec -T web wget -q -O - http://127.0.0.1:9981/hosting/discovery | grep -c '<proof-key'
   ```

   (`-T`: no terminal, so the output can go through a pipe.) It prints `1` or more. `0` means
   that the office announces no key (Collabora: it cannot read the key file) or does not answer
   yet; run the command without the `grep` to tell the two apart.
4. **The kernel's view:** `GET /v1/office` with a tenant token answers `"configured": true`, the
   `origin` is your office URL and `extensions` names the file types (`docx`, `xlsx`, `odt`, …).
   `"configured": false` long after the start means the kernel could not read the discovery or
   found no page on the office origin in it (`I3CM_OFFICE_ORIGIN`, which the overlay sets to the
   office URL): it then treats the discovery as failed and reads it again. The server's log says
   which (`WOPI discovery failed; trying again`, with the reason).
5. **Editing:** activate the module `office` in a tenant, open a document, change it, close it: a
   new version of the object exists. The version appears when the document is closed, not while
   it is open (see [ONLYOFFICE](#onlyoffice) for its periodic save). The server's log shows no
   `500` under `/wopi/` (that would be a refused proof).
6. **Two sessions** on the same document see each other's changes.
7. **Closed doors:** `curl -si https://<office host>/hosting/discovery` answers `403` with
   `X-I3cm-Proxy: denied`.
8. **Logs:** after an editing session, neither the web proxy's log (`dc logs web`) nor your TLS
   proxy's log contains `access_token`.

`tools/office-proxy-check.sh` (below) automates the proxy part of this on a throwaway project; it
does not check your running instance.

## The Collabora proof key

Collabora signs every WOPI call with an RSA key that the image does not generate.
`offers enable collabora` writes it once with `openssl` to `offers/office/keys/proof_key` and keeps
an existing one. The overlay mounts that single file read-only into the container
(`/etc/coolwsd/proof_key`). The `collabora/code` image runs as **uid 1001** and reads the key as
that user through the bind mount, so the file's owner and mode on the host decide whether the
office has a proof key:

Which of the two rows applies follows from how you
[ran `offers enable`](#running-offers-enable):

| `offers enable` run as | Directory `offers/office/keys` | Key file |
|---|---|---|
| root | 0700 | owner 1001:1001, mode 0600 |
| another user | 0700, yours | yours, mode 0644: readable for uid 1001 as "others", protected from other host users only by the directory |

The first row was seen on a running system: after `offers enable collabora` as root the key
belonged to 1001:1001 with mode 0600, Collabora read it and the discovery announced it.

`offers enable collabora` needs `openssl` on the machine where it runs (the server image has it).
Without it the command stops with a message that names the remedy; the overlay, the proxy
configuration and `offers/office.env` are written by then, the key and (on a first run) the `.local`
files are not. Install `openssl` and run the command
again, or create the key by hand (`openssl genrsa -traditional -out offers/office/keys/proof_key
2048` on any machine, then owner and mode as in the table).

A key with mode 0600 that belongs to another uid than the office's is not readable for it:
Collabora then starts without a proof key, the discovery announces none, and the kernel refuses
every WOPI call (`I3CM_WOPI_PROOF=enforce`). Check 3 above shows it.

To tighten a key written as a normal user: `sudo chown 1001:1001 offers/office/keys/proof_key`
and `sudo chmod 600 offers/office/keys/proof_key`, then `dc restart office`.

**Rootless Docker and `userns-remap`.** The container's uid 1001 is then another uid on the host,
taken from the subordinate range of the user the daemon maps to (`/etc/subuid`; the user running
rootless Docker, or `dockremap` for `userns-remap`). Either

* keep mode 0644 inside the 0700 directory (what `offers enable` does when not run as root), or
* give the key to the mapped uid with mode 0600. Find that uid by looking at the running office
  from the host: `ps -eo uid,comm | grep coolwsd` prints the host uid the office's processes run
  as; then `sudo chown <that uid> offers/office/keys/proof_key` and `chmod 600` as above. (By
  arithmetic it is the start of the subordinate range plus 1001 for `userns-remap`, and plus 1000
  for rootless Docker, where the container's uid 0 is your own user.)

In these setups a key that `offers enable` gave to the host's uid 1001 as root is **not** the
container's: fix the owner as described. The project's live check covers a daemon without user
namespaces only (key with mode 0644, and mode 0600 owned by the calling user); the remapped cases
are **not verified**.

**Another image, another user.** If the image in `offers/office.local.yaml` runs as another uid,
give the key to that uid (as the container sees it) instead of 1001.

**Uid 1001 on the host.** A key owned by 1001 with mode 0600 is readable by whatever account has
uid 1001 on the host. Check with `getent passwd 1001`. On office hosts, do not give uid 1001 to a
login account; where one exists, keep the key at mode 0644 in the 0700 directory instead (the second
row of the table).

## Saving with Collabora

Collabora saves on its own after about 30 seconds without input, and it marks that save as an
autosave (`IsAutosave`). When the document is closed with nothing changed since, it sends no save
at all, only the end of the lock (Unlock). The vendor's source says it marks these saves as
autosaves so that the host does not "optimize it away" (`DocumentBroker.cpp`, series 26.04;
**not verified** beyond that reading).

The kernel keeps an autosave in the object's buffer, not as a version. When the lock ends, by
Unlock or because the lease expired (30 minutes after the last refresh, checked every minute), a
buffer written under that lock that differs from the stored content becomes the new version, by
the same order as the manual adopt ([ONLYOFFICE](#onlyoffice) describes the buffer). So with
Collabora a version usually appears at the end of the editing session from the buffer, and the
server's log shows no regular save (PutFile without autosave) for it. Seen live before this
change: an idle pause of about 30 s before closing left the edits only in the buffer; with one
session and with two sessions on the same document.

The version is by the account that wrote the buffer (the last autosave), if that account is still
active and may write the file; otherwise by the account whose session ends the lock. When a lease
expires and the writer may no longer write, the buffer stays. If the order fails (the account lost
its right to write, a content hook refuses), the lock still ends and the buffer stays for the
manual adopt; the server logs a warning, at most once an hour per object. A buffer of an earlier
lock is never taken by a later one, and a save or a new lock that comes first always wins.

Limits:

* **One buffer per object.** Co-editing sessions share it: the autosave of one replaces the
  other's. What is taken at the end of the lock is the last autosave of any session.
* **A gap after expiry.** An expired lease is swept every minute and its row is kept for an hour.
  If a new lock is taken within that minute and held for more than an hour, the expired lock's
  buffer is no longer taken automatically: it stays for 7 days for the manual adopt
  (`POST /v1/objects/{id}/wopi-buffer/adopt`), unless an autosave of the new session replaces it.
* **Tenants being synced** after a deploy are taken by a later sweep, once they are open.

## ONLYOFFICE

* **A version is created when the document is closed.** On its own ONLYOFFICE saves once, when
  the last editor closes the document; that save creates the new version of the object. Tell
  users that closing the document is what saves.
* **The periodic save fills the recovery buffer, it creates no version.** The offer mounts
  `offers/office/onlyoffice.local.json` into the container as a configuration layer that turns
  ONLYOFFICE's forcesave on: every 5 minutes while a document has changes. Seen live on the pinned
  image: the saves arrive at that interval (the first one a little under 6 minutes after the first
  input), and each carries `X-LOOL-WOPI-IsAutosave: true`. The kernel treats a save marked this
  way as an autosave: it replaces the object's recovery buffer (the autosave buffer of
  [the API](../developer/api.md#online-office-wopi)) and writes no version, so the version history
  holds one entry per editing session and not one every 5 minutes. This is intended. The file is
  generated; to change the interval, mount a file of your own at the same path through
  `offers/office.local.yaml`.
* **What the buffer is for.** The closing save drops the buffer: it is no longer needed, and the
  end of the lock then finds nothing to take (one version per session, not two). When the closing
  save never arrives (the office or its host fails), the end of the lock (Unlock, or the lease
  expiring 30 minutes after the last refresh) takes the buffer as the new version, as with
  Collabora ([Saving with Collabora](#saving-with-collabora)); lost is what was typed after the
  last periodic save, at most about the interval. When the kernel refuses the closing save (see
  the next point), or taking the buffer failed, the buffer stays. An account with the
  right to write the file reads it with `GET /v1/objects/{id}/wopi-buffer` (the header
  `X-I3cm-Buffer-Updated` says from when it is, `X-I3cm-Buffer-Locked` whether the office's lock
  still runs), makes it the new version with `POST /v1/objects/{id}/wopi-buffer/adopt` or
  discards it with `DELETE`. Adopting and discarding work once the office's lock has ended (it
  runs out 30 minutes after the office last refreshed it; `lock.held` before that). The buffer is
  kept for 7 days after its last write, then it is gone. There is no operator command and no
  button in the web interface for it: it is reached through the API only, with a token of such an
  account. Adopting replaces the current content with the buffer, so when somebody else has
  written the file meanwhile, download and compare first. Seen live: the buffer was read after a
  refused closing save. The case of a failed office follows from the kernel's code and was **not
  tried**.
* **A refused closing save and the "forgotten file".** The kernel refuses the save (409) when the
  editing lease was broken and somebody else wrote the file meanwhile. The user is not told.
  ONLYOFFICE keeps its last state inside its own container as a "forgotten file", in its data
  directory (`/var/lib/onlyoffice`); i3cm has the buffer described above and nothing newer. The
  overlay names no volume for that directory: if you want such files to survive a re-created
  container, mount a local volume there in `offers/office.local.yaml`. Avoid the situation: do
  not break the lease of a document that is open in the office. WOPI calls also fail while a
  tenant answers `503 tenant.syncing` after a deploy (the offices do not repeat them); what
  ONLYOFFICE does with a save refused that way was not examined, so deploy outside editing hours.
* **The access token in ONLYOFFICE's own log.** When a WOPI call fails, ONLYOFFICE writes the URL
  with its `access_token` into its log (`/var/log/onlyoffice`), and it has no masking. A token is
  valid for up to 10 hours. Keep that log on a local volume, with a short retention, and never
  ship it to a log service or attach it to a support request unread. The kernel and the proxies
  do not log the token.
* **Wait after the start.** ONLYOFFICE reports itself healthy but restarts its document service
  about 2 minutes after the container started (it generates its fonts). Sessions opened in that
  window break and their edits are lost. After `dc up -d office` (and after every update) wait
  about 2 minutes, or until `dc logs office` stops reporting the restart, before users open
  documents. Seen live on the pinned image.
* **Port binding.** As for Collabora: an `http://` office URL with a port binds that port on all
  addresses of the host; set `I3CM_OFFICE_BIND=127.0.0.1:<port>` in `offers/office.local.env`.
* **Private addresses.** ONLYOFFICE 10 calls a WOPI host on a private address only when its IP
  filter names exactly that address, hence the fixed office subnet and proxy address
  ([configuration.md](configuration.md#online-office-offers)). Do not switch that protection off.
* **Proof keys.** ONLYOFFICE generates its own and keeps them in its data; a container started
  without that data announces new keys, which the kernel picks up from the discovery after the
  first failed proof (at most once a minute).

Editing sessions in a browser through the deny-by-default proxy rules were run with a pre-release
build of 0.11.1: ONLYOFFICE opened, edited and saved with the generated rules unchanged and no
request was refused; Collabora did so once its WebSocket path `/cool/ws` was let through, which
the generated rules now do. With the final rules and kernel a browser session has **not been
repeated**; the [live check](#the-live-check) covers them without a browser. If the editor fails
to load something, the response carries `X-I3cm-Proxy: denied` for the path that was refused.
Report it rather than opening the proxy.

## The live check

```sh
make catalog
sh tools/office-proxy-check.sh <path of the server binary>
```

It works in a temporary directory under a Compose project of its own, publishes its ports on free
loopback ports only and removes everything afterwards (containers, volumes, network, directory).
Each run writes an office subnet of its own (`10.250.<N>.0/24`, N between 20 and 219, taken from
the process id) into its `offers/office.local.env`, so it does not need the default office subnet
and can run on a host where an office offer is running. A network of the host that already uses
the subnet a run picked would still make that run fail (run it again).

Requirements:

* Docker with a Compose that knows `!reset` and `!override` (documented by Compose from 2.24 on;
  the minimum was **not verified**), and a network connection or the images pulled beforehand:
  `nginx:1.27-alpine`, `postgres:17`, `debian:trixie-slim`, `curlimages/curl:8.11.1` and the two
  pinned office images, `onlyoffice/documentserver:10.0.0.1` and `collabora/code:26.04.6.2.1`
  (several GB).
* `catalog.json` at the root of the source tree: without it the script exits with status 2
  (`run make catalog first`).
* A server binary that runs on Debian trixie (glibc 2.41), on the host and in the container: the
  script calls it on the host for `offers enable` (which needs `openssl` there for the Collabora
  key) and mounts it into a plain `debian:trixie-slim` container as the kernel, instead of
  building the server image. A binary built on a system with a newer glibc does not start there.

For each offer in turn (ONLYOFFICE, then Collabora on the same project) it runs `offers enable`
with test addresses, starts the generated overlay unchanged together with `compose.ui.yaml` (the
web proxy and the database), the pinned office image and the given binary, and checks from a
container on the Compose network:

* the allowlist: what the editor needs passes (assets, editor page, WebSocket upgrade, editor
  calls), a sample of everything else answers 403 marked `X-I3cm-Proxy: denied` (conversion,
  commands, admin, metrics, discovery from outside, `..` in any encoding);
* Collabora's WebSocket paths `/cool/ws` and `/cool/collab/ws`: passed with the WOPISrc of a file
  of this instance, refused without a WOPISrc and with a foreign one;
* the WOPISrc guard: encoded, bracketed or repeated parameter names, and every value that is not
  exactly a file of this instance;
* end to end: it creates a tenant in that kernel and asserts that `GET /v1/office` answers
  `"configured": true` with the office's origin, that is, the kernel read the discovery through
  the proxy's port 9981 and kept the office's pages (it waits up to 10 minutes for this);
* the discovery on port 9981 names the configured office host;
* the proxy's fixed address and the office's address from the dynamic range;
* no token in the proxy's access log;
* Collabora: the discovery announces a proof key; whether it is still announced with mode 0600
  owned by the calling user is reported as a note, not as a failure;
* switching from one offer to the other on the same project, and that Compose refuses an office
  network of an earlier version without the subnet;
* with an `https://` office URL (ONLYOFFICE): `GET /v1/office` answers `"configured": true` with
  the origin `https://<host>` (no `:443`). This checks the generated configuration and the origin
  only; the check runs without TLS. TLS termination in front of the office is checked by hand
  ([TLS by hand](#tls-by-hand)).

### TLS by hand

The live check never terminates TLS. Before the first production use behind your TLS proxy:

1. `offers/office.env` has `I3CM_OFFICE_SCHEME=https` and `I3CM_OFFICE_TLS=true` (written by
   `offers enable` from an `https://` office URL; run it again if the URL changed).
2. Collabora: `dc config` shows the office command with `--o:ssl.enable=false
   --o:ssl.termination=true`. Collabora then serves plain HTTP behind the proxy and writes
   `https://` URLs. In the browser's developer tools (network tab), the editor's WebSocket is
   `wss://<office host>/cool/…` and no request goes to `http://`.
3. ONLYOFFICE: the web proxy passes `X-Forwarded-Proto: https` (from `I3CM_OFFICE_SCHEME`, never
   from the client). In the developer tools, the editor's scripts and its WebSocket load from
   `https://` and `wss://<office host>/`; mixed-content warnings in the console mean the scheme is
   wrong.
4. `GET /v1/office` answers `"configured": true` with `"origin": "https://<office host>"`.
5. Open, change and close a document (step 5 of the [manual checks](#manual-checks)): a new version
   exists.

It ends with `office proxies: all checks passed` or with `office proxies: checks failed` and
status 1. It opens no document: editing in a browser stays a manual check. It is not part of
`make test`, which needs no Docker.
