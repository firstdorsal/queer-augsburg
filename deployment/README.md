# Deployment

Production runs the rendered compose project in `deployment/results/` (project name
`results`) on turing, in `/mnt/alpha/manifest/server/public/queer-augsburg`. CI builds
`qa-server` and `qa-web` from `main` and pushes them as `:latest` and `:<short sha>` (the
first 8 characters of the commit). `qa-web` runs `:latest`; `qa-server` runs one fixed build,
never `:latest` ("Server image"). **Exception: from O0 of "The own login" until the release of
its "After the window", `qa-web` is pinned too**, first to O0's digest, from day step 6 on to
the release's `:<short sha>`; a pull then fetches the pinned image again and deploys nothing,
and a web update goes out only by "Web updates until After the window" there. root's login
shell on turing is fish, so every block for turing here goes through
`ssh root@turing 'bash -s' <<'EOF'` (or `'bash -s' <script`), which runs it in bash, and the
own login's steps through `deployment/own-auth/on-turing.sh`, which does the same; the few
blocks for your own machine say so.

## CI

`.github/workflows/ci.yml`, on GitHub Actions
(`https://github.com/firstdorsal/queer-augsburg/actions`). `test-server`, `test-deployment` and
`test-web` run on every push and pull request. A push to `main` then builds both images, for its
last commit and only when all three passed: `docker-build-server` and `docker-build-web` push
`:<short sha>` and move `:latest` to it while that commit is still the head of `main`
(`deployment/ci/move-latest.sh`). A red test job means no images for that push.

-   **The registry** is GitHub's (`ghcr.io/firstdorsal/queer-augsburg-server` and `-web`). The
    image jobs log in with the workflow's own token; in the committed workflow they alone have
    `packages: write`, and only a push to `main` runs them. The token is no secret of `main`
    alone: whoever can push a branch can push a workflow that writes the packages (today only
    the owner). Both packages are public (package settings → "Change visibility"), so turing
    pulls without a login. Until 2026-12 the images were on Docker Hub
    under `firstdorsal/queer-augsburg-…`; "The move to GHCR" below renamed what turing runs.
-   **The first run on `main`** creates both packages, private and linked to this repository
    (the source label). Then: make each public (package settings → "Change visibility") and
    check from turing that `docker pull ghcr.io/firstdorsal/queer-augsburg-web:<short sha>`
    works without a login. If the first tag check stops instead (the registry gave no token, or
    answered something else than 404 for the package that does not exist yet), nothing was
    pushed: read its line, fix the cause and rerun the failed job.
-   **A red image job:** rerun only the failed job. A job that failed after it pushed its
    `:<short sha>` stops at the tag check on every rerun (`deployment/ci/registry-tag-free.sh`):
    that commit keeps its image but no green job, and a release takes a new commit.
-   **Advisories** of `server/Cargo.lock` and `web/pnpm-lock.yaml` come as Dependabot alerts on
    GitHub, vulnerabilities only; an accepted one is dismissed there with its reason. RustSec's
    warnings (unmaintained crates) need a local `cd server && cargo audit`. Dependabot also opens
    one pull request a week for the actions the workflow pins by commit sha.
-   **A change to the workflow:** `bash deployment/tests/ci-config.sh` checks what it must keep,
    actionlint its syntax; run both before the push.
-   **turing's checkout** fetches from `https://github.com/firstdorsal/queer-augsburg`
    (`git -C /mnt/alpha/manifest/server/public/queer-augsburg remote get-url origin`), which every
    `git fetch origin` below reads.

### The move to GHCR (once)

Once, after the first push to `main` that GitHub built and after both packages were made public,
before that push's release (`server-update`, then `web-update`). The release steps take the
images under the new name; this block renames what turing runs to it, without a pull and
without restarting anything. It first checks that the live compose file names `qa-server` by
`QA_SERVER_IMAGE_TAG` and `qa-web` by a short-sha tag, and the release's rendered one (`$W/staged`)
both by the plain names, all under the old names, and stops with nothing changed otherwise (also
when it ran already). Then it keeps both files in `$W`, renames their two image lines and the one
comment line the same push changed there, so that `server-update` finds them as the release
renders them (it stops on any other difference, with nothing changed); gives every image turing
has under a tag of the old name (`:latest` apart) the same tag under the new one (the same image
ID, so the running release and the way back of `server-back` are found without a pull); and
turns turing's checkout to GitHub.

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
REPO=/mnt/alpha/manifest/server/public/queer-augsburg
W=/root/qa-own-auth
LIVE=$REPO/deployment/results/docker-compose.yml
STAGED=$W/staged/docker-compose.yml
SERVER_LINE=' *image: firstdorsal/queer-augsburg-server:\$\{QA_SERVER_IMAGE_TAG:\?[^}]*\}'
[ -f "$LIVE" ] && [ -f "$STAGED" ] &&
    [ "$(grep -cxE "$SERVER_LINE" "$LIVE")" = 1 ] &&
    [ "$(grep -cxE ' *image: firstdorsal/queer-augsburg-web:[0-9a-f]{8}' "$LIVE")" = 1 ] &&
    [ "$(grep -cxE "$SERVER_LINE" "$STAGED")" = 1 ] &&
    [ "$(grep -cxE ' *image: firstdorsal/queer-augsburg-web' "$STAGED")" = 1 ] ||
    { echo "STOP: the compose files do not name the images as before the move; nothing was changed"; exit 1; }
for f in "$LIVE" "$STAGED"; do
    cp "$f" "$W/pre-ghcr-$(basename "$(dirname "$f")").yml"
    sed -i -E -e 's#^( *image: )firstdorsal/queer-augsburg-(server|web)([:@]|$)#\1ghcr.io/firstdorsal/queer-augsburg-\2\3#' \
        -e 's|^( *# \(server/dev/docker-compose\.yml and )\.gitlab-ci\.yml( set the same arguments\)\.)$|\1.github/workflows/ci.yml\2|' "$f"
    [ "$(grep -cE '^ *image: ghcr\.io/firstdorsal/queer-augsburg-(server|web)([:@]|$)' "$f")" = 2 ] &&
        ! grep -qE '(^|[^/])firstdorsal/queer-augsburg-|gitlab-ci' "$f" ||
        { echo "STOP: $f still names the old registry or CI; the copy from before is in $W"; exit 1; }
done
docker images --format '{{.Repository}}:{{.Tag}}' |
    { grep -E '^firstdorsal/queer-augsburg-(server|web):' || true; } |
    { grep -vE ':(latest|<none>)$' || true; } |
    while read -r old; do docker tag "$old" "ghcr.io/$old"; done
git -C "$REPO" remote set-url origin https://github.com/firstdorsal/queer-augsburg
git -C "$REPO" fetch origin
docker compose -p results -f "$LIVE" config --images >"$W/ghcr-images"
cat "$W/ghcr-images"
[ "$(grep -cE '^ghcr\.io/firstdorsal/queer-augsburg-(server|web):[0-9a-f]{8}$' "$W/ghcr-images")" = 2 ] ||
    { echo "STOP: compose does not name both images on ghcr.io by their tags; the copies from before are in $W"; exit 1; }
grep -E '^ghcr\.io/' "$W/ghcr-images" | while read -r image; do
    docker image inspect "$image" >/dev/null || { echo "STOP: $image is not on turing"; exit 1; }
done
echo "MOVED TO GHCR"
EOF
```

The list names `qa-server` and `qa-web` on `ghcr.io` with the tags they run, both found on
turing; then `server-update <short sha>`, `web-update <short sha>` and `day9-upload` of that push
as usual. Until both updates ran, `update-containers.sh` stops (the registry has no image of the
running tags, they are only on turing), and an `up` without a service name recreates
`qa-server` and `qa-web` (same images). Every build from before the move is on turing only:
`web-update` to one of them stops (it pulls), `server-back` finds the recorded build here. The
web's way back to the bundle from before the own login (`$W/web-image`, a Docker Hub digest) is
not moved: it is not needed any more (owner, 2026-12-17).

## Order of updates

-   **Pull only after the CI image jobs of the commit are green.** Every push to `main` builds
    both images in parallel after the tests, and either may be pushed first; a pull in between
    mixes versions.
-   **When the server's rules change, update the server first** (a new request field, or a
    rule that now allows more). An old web works with a new server, a new web against an
    old server does not:
    -   `place_to_be_announced` (2026-10): request bodies such as `NewMeeting` reject unknown
        fields, so every bulk import fails (422).
    -   Hybrid meetings (2026-10): the old server drops the place of a hybrid meeting saved
        in the editor, without an error, and refuses hybrid bulk imports (422).
-   Tag the running web image before pulling (e.g. `:pre-<feature>`) to be able to go back;
    the server goes back by its tag ("Server image"). The own login's way back needs no tag
    (O0 pins the running web by its digest).
-   **While the own login pins `qa-web`** (from its O0 until the release of its "After the
    window"), a web update is not a pull: "The own login" → "Web updates until After the
    window" sets the new commit's short sha and checks the `NEW WEB RUNNING` line. Between
    the merge of the own login and its day step 6 there is no web update at all: every web
    build of `main` then has the new login, which fails against the old server.

## Server image

`qa-server` runs one fixed build. CI moves `:latest` with every build on `main`, so with the
server on `:latest` a pull of every service (`update-containers.sh`, a web deploy that pulls
without a service name) followed by any `up` recreates the server from whatever `main` built
last. How the build is fixed, by time:

-   **Before step P1 of the Postgres cutover** (production up to the cutover, 2026-11-15): the
    untagged image, which is `:latest`. Harmless while every build on `main` reads MongoDB,
    and the reason P1 comes **before** the cutover commit is merged.
-   **From P1 to day step 3**: `results/docker-compose.yml` names the running Mongo build by
    its registry digest (`firstdorsal/queer-augsburg-server@sha256:…`, written by
    `pin-mongo-server.sh`). A pull fetches exactly that image, so pulls, `update-containers.sh`,
    web deploys and `up` keep the Mongo build although `:latest` is the Postgres build from the
    merge on (`deployment/tests/pin-mongo-server-docker.sh` shows both: the swap without the
    pin, none with it). In this time the next server update is the cutover itself. Do not edit
    the server's image line and do not render templates into `results/` (`start.sh`); day
    step 3 is the one step that replaces the compose file.
-   **From day step 3 on** (production since the cutover on 2026-11-15, first with
    `1f601785`): `ghcr.io/firstdorsal/queer-augsburg-server:${QA_SERVER_IMAGE_TAG}` (until
    "The move to GHCR" `firstdorsal/queer-augsburg-server:…` on Docker Hub, as the records of
    the cutover and of the own login's rollout below name it), and
    compose refuses `config`, `pull`, `create` and `up` of the project while that line is
    missing from `results/.env`. `ps`, `stop`, `restart`, `rm`, `logs`, `exec` and `down`
    still work: called with `-p results` and without `-f`, compose does not read the compose
    file for them at all and finds the containers by their project label (with a broken or
    missing file too; checked with compose 5.1.3 and 5.4.0). The tag is the short sha of one
    commit, so a pull fetches that commit's build and nothing else, and which build runs is
    one line. Going back inside the cutover's window (R1) puts P1's digest pin back; after
    the window the tag is all there is.

`update-containers.sh` refuses to pull while the compose names the server without a tag or as
`:latest`. turing's own checkout has an older copy that pulls without asking; the pin is what
makes that copy safe too. A server update from day step 3 on, with the short sha of the commit
whose image job is green:

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
S=/root/qa-cutover/src/deployment
cd /mnt/alpha/manifest/server/public/queer-augsburg/deployment/results
bash "$S/set-server-image.sh" .env <short sha>
docker compose -p results pull qa-server
docker compose -p results up -d --no-deps qa-server
EOF
```

`set-server-image.sh` prints the tag it replaced; going back is the same with that tag, as long as
that tag knows every migration the database has (a tag from before a migration does not start on a
database that has it; back behind the own login's release commit is "The own login" → "Going back").
**Until the own login's "After the window" a server update is not this block**: `$W/sha` names the
release that runs, and the release of the second factor brings a migration, so it goes by "The own
login" → "Server updates until After the window" (`server-update`, with `server-back` as its way
back). `S` is the deployment directory of a checkout of the Postgres cutover commit or a later one:
turing's own checkout is older and carries local edits (`update-deployment.sh` would reset them), so
the cutover makes one in `/root/qa-cutover/src`. A server older than the cutover reads MongoDB, so
after the cutover only tags from the cutover commit on run ("Rolling back the server").

## After a web update

From O0 of "The own login" until the release of its "After the window", `qa-web` is pinned, and
`update-containers.sh` or `pull qa-web` with `up -d qa-web` deploy nothing (the script prints
the web image it pulled, which then shows the pin): the update goes out by "The own login" →
"Web updates until After the window".

Open pages keep the old bundle until the service worker has loaded the new one, which can
take two reloads. Editors reload until the editor shows the new controls (for hybrid
meetings: "Vor Ort", "Hybrid (vor Ort und online)", "Nur online").

Hybrid meetings (2026-10): an old editor keeps the chosen place when "Online-Treffen (kein
Ort)" is ticked, and the new server saves that as a hybrid meeting, place and online. The
request is the same as for a real hybrid meeting, so the server cannot refuse it. Count the
hybrid meetings before the deploy (expected: 0) and list them in the days after; the board
checks each listed one:

```sh
ssh root@turing 'bash -s' <<'EOF'
docker exec qa-pg psql -U qa_owner -d queer-augsburg -c "
SELECT m._id, m.title, m.time, m.status, m.location_name, m.place_to_be_announced,
       (SELECT jsonb_build_object('at', c.at, 'by', c.by) FROM meeting_changes c
        WHERE c.meeting_id = m._id ORDER BY c.position DESC LIMIT 1) AS last_change
FROM meetings m
WHERE m.online_platform IS NOT NULL AND m.deleted_at IS NULL
  AND (m.place_id IS NOT NULL OR m.location_name IS NOT NULL OR m.place_to_be_announced)"
EOF
```

(Until the cutover the same question goes to Mongo:
`db.meetings.find({online: {$ne: null}, deleted_at: null, $or: [{place_id: {$ne: null}}, {location: {$ne: null}}, {place_to_be_announced: true}]})`
through `docker exec qa-db mongosh` as in the git history of this file.)

## Versions

-   turing, read there on 2026-11-07:
    Docker Compose 5.1.3 (Arch package `docker-compose 5.1.3-1`; `docker compose version`
    prints v5.1.3), Docker 29.4.2 (`docker 1:29.4.2-1`) and buildx 0.33.0
    (`docker-buildx 0.33.0-1`). Both plugins are in the system plugin directory
    `/usr/lib/docker/cli-plugins/` (`docker-buildx` 0.33.0 next to `docker-compose` 5.1.3),
    and buildx's default builder, driver `docker`, runs; so `docker build` (the migrator
    image) and `docker compose … --build` (`qa-backup`) build with that buildx (read there on
    2026-11-07 too). The blocks of the Postgres cutover were tested with that
    compose release (the docker tests below, on a local Docker 29.9.1). Arch is rolling, so
    any `pacman -Syu` can bring another compose: day step 1, R1 and R2 stop on any other
    version, and P1's config hash may come out differently under another one. Leave
    turing's packages alone from P1 until the cutover window has passed.
-   `server/Cargo.lock` decides what is built (`--locked` in CI and in the image). After
    changing `server/Cargo.toml`, commit the lock file too, or both fail.
-   The server's database is Postgres 18 (`qa-pg`, image pinned to `postgres:18.6-alpine` in
    the template; a newer 18.x is a pull, 19 is a planned step with a dump first). The
    schema is `server/migrations-sql/`, applied by the server at every start. Test database
    changes against the same image: `server/dev/docker-compose.yml` sets `TEST_DATABASE_URL`
    up, CI runs the tests with the same image and initdb arguments. A query or schema change
    also regenerates `server/.sqlx/` (`cargo sqlx prepare`; CI fails on a stale one with
    `prepare --check`) with sqlx-cli 0.9.0, the version CI installs and `.sqlx/` was made with:
    `cargo install sqlx-cli --version 0.9.0 --no-default-features --features postgres --locked`,
    then `sqlx --version` must print `sqlx-cli 0.9.0`. CI's `test-deployment`
    runs `deployment/tests/postgres.sh` in that image: `pg-init.sql` through the image's
    entrypoint, the schema and a later migration applied as `qa_app`, the backup job's dump
    restored and compared. By hand, from the repository root:
    `docker run --rm -v "$PWD":/src:ro postgres:18.6-alpine bash /src/deployment/tests/postgres.sh`.
    `deployment/tests/env-scripts.sh` (also in `test-deployment`) covers the `.env` scripts,
    P1's compose rewrite and `update-containers.sh`'s refusal;
    `deployment/tests/pin-mongo-server-docker.sh` runs P1 and the pulls after it against a
    real daemon, so only by hand (needs docker, curl and a port:
    `PIN_TEST_REGISTRY_PORT=$(port-registry alloc deploy-pin-registry) bash deployment/tests/pin-mongo-server-docker.sh`).
    `deployment/tests/cutover-remove-server-docker.sh` reads the blocks of P4, day steps 1 to
    5 and 8, day step 2's stop-settings fix, R1, R2 and "Trying again" from this file and runs
    each whole against stand-ins on a real daemon, so also only by hand (needs docker).
    `postgres:18.6-alpine` stands in for every container and is a real `qa-pg` on a volume
    `qa-pg`, with `pg-init.sql` and the template's `POSTGRES_INITDB_ARGS`; one more init script
    holds its first start for 10 s after `pg-init.sql`, while it listens on its socket only, so
    that day step 3 returning before `qa-pg` takes connections over TCP is seen. The
    stand-in `qa-server` stops with the signal and grace period of the template and
    `server/Dockerfile`, and its save takes as long as the server's rooms may
    (`ROOMS_SHUTDOWN_TIMEOUT` in `server/src/main.rs`, 15 s, so that a stop with `-t 10` or
    less loses it); the test checks that the save was finished, and that the grace period is
    at least that timeout plus 5 s. Day step 2's stop check must expect exactly that signal
    and grace period, and stops a `qa-server` without `stop_grace_period` or with `SIGKILL`
    before it touches it. The stand-in `qa-ofelia` logs `New job registered "<name>"` for each
    job of its config a few seconds after it starts, as ofelia does (the text measured with
    `mcuadros/ofelia:latest`), and depends on the services the template's `qa-ofelia` depends
    on (before the cutover without `qa-pg`). One of them, `qa-backup`, differs between the old
    and the new stand-in compose file. In production their definitions are the same in both
    files (P4), and compose recreates a dependency only when its definition differs
    (measured with both versions), so the difference is there to make a dependency R1 or day
    step 5 would converge show. The stand-in `qa-backup` mounts the backup volume, and its
    `python3` takes step 8's upload as a copy of the volume, or fails. R1 runs right after
    day step 2 (no `qa-pg`), after a day step 2 that failed after the `rm` and was pasted
    again, after a day step 3 that failed before `qa-pg` existed, after the day steps 2 to 4
    as this file has them, after a day step 4 that failed, and after R2 (also after a day
    step 5 that failed, and after an R2 that failed): each time the old compose file and
    config must be live, the old server listening on the old config, `qa-ofelia` created
    again with the old jobs, `qa-pg` stopped or never created, every other container the
    same as before R1 (same id), P1's check last. "Trying again" must remove the volume
    `qa-pg` when the server never ran on it, and refuse while no rollback dump of it passed
    its restore check and was uploaded by step 8 (also after the server ran again since).
    `pg-restore-check.sh` is the real one, the migrator, `mongodump` and the other scripts
    of the checkout are stubs that refuse other arguments than the blocks give. P1's check
    is a stub that decides as the real `--check` does: by the image compose resolves for
    `qa-server` from the live file and the image id `qa-server` runs (the stand-in's old
    file names the server's image by its digest, the new one by a tag). Like the real check
    it passes a file or config edited elsewhere (`pin-mongo-server-docker.sh` measured the
    real one); day step 2's own comparison with what P1 saved stops on that, and day step
    3's with what P4 compared. The test makes the blocks fail too: a failing P1 check (in
    day step 2, and at the end of R1 pasted a second time), files edited since P1 or P4,
    Mongo dump, `migrate-config.sh`, the migrator, the restore check of day step 4, an
    `ofelia.conf` without the new job, a server that never listens (day step 5 and R1),
    `pg_dump` or restore check of R2, a config R1 cannot restore, a compose file R1's
    `config -q` refuses, a missing rollback dump at step 8: each must stop its block, and
    after the next step this file gives for it, the block goes through. Of the blocks only
    `D=`, `W=`, the backup volume R2's migrator mounts and, when the test runs another
    compose than the one recorded above, the version in R1's and R2's compose checks change,
    and the test checks that with `diff`. The stand-in is stricter than the server in one
    way: the server also saves on SIGINT, the stand-in only on the stop signal. The stand-in
    `mongodump` records whether the server had saved before it ran. `env-scripts.sh` runs day step 1's
    block against a stub `docker` too: it must pass with exactly the compose version
    recorded above and stop on any other (also with a suffix such as `-rc1`, blanks around
    it, on two lines, or an empty answer); R1 and R2 must start with the same check and stop
    before any other docker call; day step 2's `mongodump` and `migrate-config.sh` lines must
    be the rehearsal's, which run against the real `qa-db`, and its stop check must expect
    the signal and grace period of the template and `server/Dockerfile`; P6's clean-up, the
    anonymized copy, day step 4, R2 and step 8 must stop before any docker call when the
    name they read from `/root/qa-cutover` is empty or not one of theirs. Both docker
    tests talk to the local daemon only and refuse a remote `DOCKER_HOST` or
    `DOCKER_CONTEXT`. `COMPOSE` names the compose binary they run as `docker compose`; for
    turing's version, in an empty directory:
    `curl -fsSL --remote-name-all https://github.com/docker/compose/releases/download/v5.1.3/docker-compose-linux-x86_64{,.sha256} && sha256sum -c docker-compose-linux-x86_64.sha256 && chmod +x docker-compose-linux-x86_64`,
    then from the repository root
    `COMPOSE=<that directory>/docker-compose-linux-x86_64 bash deployment/tests/cutover-remove-server-docker.sh`
    (and the same `COMPOSE=…` in front of the pin test). Without `COMPOSE` they run the local
    `docker compose`.
    `backup/tests/healthcheck.sh` builds the `qa-backup` image and runs its `HEALTHCHECK`
    command against a recent, an outdated and a missing last backup, also only by hand
    (needs docker). Until 2026-11 that command named `/src/healthcheck.py`, which the image
    does not have, so `qa-backup` reported `unhealthy` while its backups ran; after a change
    in `backup/`, rebuild it on turing once its checkout has the change (the build context is the
    checkout's `backup/`): `docker compose -p results up -d --build --no-deps qa-backup`.
-   MongoDB 7.0 (`qa-db`, built from `mongodb/Dockerfile`) stays in the template until the
    rollback window of the Postgres cutover has passed; nothing connects to it any more.
    `qa-interossea-db` is the login service's own Mongo, built from the same `mongodb/`, and is
    not part of this.

## Database

-   Console: `docker exec -it qa-pg psql -U qa_owner -d queer-augsburg`. The socket inside the
    container needs no password; nothing is published on the host.
-   Two roles. `qa_app` owns every table and type of the schema: the server connects as it
    (`db.url` in `qa-server.yml`) and applies `server/migrations-sql/` at every start, and a
    migration can only change what its role owns; the migrator of the cutover runs as it too.
    `qa_owner` is the container's superuser for the console, dumps and restores, and creates
    nothing in the schema. `pg-owner-check.sql` fails and names every object another role
    owns (from the deployment directory):
    `docker exec -i qa-pg psql -X -U qa_owner -d queer-augsburg < pg-owner-check.sql`.
-   Both passwords are in `results/.env` (`POSTGRES_PASSWORD_QA`, `POSTGRES_APP_PASSWORD_QA`),
    letters and digits only: the app password goes into `db.url` unencoded, and `pg-init.sql`
    refuses anything else. `qa_app` is created by `config/pg-init.sql` **once, when the volume
    is empty**; a password changed in `.env` afterwards must also be set with
    `ALTER ROLE qa_app PASSWORD '…'`.
-   Backups: the `backup-qa-pg` job in `config/ofelia.conf` writes
    `/backup/queer-augsburg.pgdump` (`pg_dump -Fc`) into the `qa-backup` volume on the same
    schedule as the Mongo dumps, and `backup_script.py` archives the volume as before. ofelia
    reads its jobs only when it starts: after a change of `ofelia.conf`,
    `docker compose -p results up -d --no-deps --force-recreate qa-ofelia`, and
    `docker logs qa-ofelia` lists every job (`New job registered …`). A dump counts once it
    has been restored:
    `docker exec -i qa-pg sh -s -- /backup/queer-augsburg.pgdump --live-may-differ < pg-restore-check.sh`
    restores it into a throwaway database, compares it with the live one table by table and
    drops it again (without `--live-may-differ` the rows must be equal too, which holds only
    while nothing writes). A dump by hand is the job's command:
    `docker exec qa-pg sh -c 'pg_dump -Fc -U qa_owner -d queer-augsburg -f /backup/queer-augsburg.pgdump.part && mv -f /backup/queer-augsburg.pgdump.part /backup/queer-augsburg.pgdump'`.
-   Restore into the running database: `docker compose -p results stop qa-server`, then
    `docker exec qa-pg pg_restore --clean --if-exists -U qa_owner -d queer-augsburg /backup/queer-augsburg.pgdump`,
    then start it with `docker compose -p results up -d --no-deps qa-server`. `--clean` drops and
    recreates every table, so this replaces everything, including the documents' live state. The
    dump carries the owners, so `qa_app` owns everything afterwards as before. **Inside the own
    login's window** (until `after-window-cleanup` leaves `/root/qa-own-auth.window-closed`) a
    restore goes another way: into a fresh database, followed by `after-restore`, also without
    parked rows ("The own login" → "A restore inside the window"). `--clean` keeps the objects of
    a migration the dump does not have, and the next server would apply it again over them. After
    `abandon` this plain restore applies again, for dumps taken after it (`after-restore` refuses
    after an abandon).

## After a server update

The server stops at startup if it cannot reach the database or apply a schema migration, and
`restart: always` turns that into a loop. Check after every update:

-   `docker logs qa-server` shows "Listening on" and `docker ps` a growing uptime.
-   A release with a new file in `server/migrations-sql/` has applied it:
    `docker exec qa-pg psql -U qa_owner -d queer-augsburg -c 'SELECT version, description, success FROM _sqlx_migrations ORDER BY version'`
    lists it with `success = t`. A migration that failed halfway is listed with `f`, and the
    server refuses to start until it is repaired by hand (fix the data, delete that row).
    `must be owner of …` means an object belongs to another role than `qa_app`:
    `pg-owner-check.sql` ("Database") names it.
-   `https://api.queer-augsburg.de/api/meetings_overview/` and `/api/ical_feed/` answer 200.
-   Logging in by a mailed link works and `/ich` shows your data. The mail goes out through
    `mail:` of `qa-server.yml`; a failed send is logged as `auth: login mail failed (<kind>)`,
    never with the address. Sessions live in `qa-pg`, so an update logs nobody out.
-   Saving an existing meeting unchanged works.

## Documents

`UpdateDocuments` lets a person create, edit, sort and delete documents; no page assigns it.
Grant it by the person's login email ("The own login") and check; granting twice changes
nothing:

```sh
ssh root@turing 'bash -s' <<'EOF'
docker exec qa-pg psql -U qa_owner -d queer-augsburg -c "
UPDATE users SET capabilities = array_append(capabilities, 'UpdateDocuments')
WHERE email = fold_login_email('name@example.org')
  AND NOT ('UpdateDocuments' = ANY(capabilities));
SELECT _id FROM users WHERE 'UpdateDocuments' = ANY(capabilities)"
EOF
```

`UPDATE 0` means no account has that login email or the person already had it. (Before the
own login there was no login email: the grant went by `members.email` of a person who had
logged in once and submitted member data, as in the git history of this file.) To take it away, use
`SET capabilities = array_remove(capabilities, 'UpdateDocuments')` with the same
`WHERE email = fold_login_email('name@example.org')` (without the `AND NOT …`
line).
An open editor then closes within 30 seconds; verified members and meeting editors can still
read. Leaving the association does not remove it, so take it away when someone leaves.

A deploy of the server disconnects editors for a few seconds (2.2 s measured). Nothing is lost:
the server saves on SIGTERM (`STOPSIGNAL SIGTERM`, `stop_grace_period: 20s`), and browsers push
back what it has not seen. Sessions live in `qa-pg`, so the editors reconnect with the same
session. A logout, "Überall abmelden" on another device, or ending one login by its id from
another device (`POST /api/auth/session_revoke/`) closes the open editors of the sessions it
ends at once (close code 4401). There must only ever be one server process, as rooms live in its
memory.

Backups are the jobs in `config/ofelia.conf`, `@weekly` on turing; they cover the whole
database ("Database" above). So `document_versions` is what helps with a mistake in one
document, and a dump by hand is worth it before risky work.

The first rollout:

1.  Dump the database and tag the running images `:pre-documents`.
2.  On turing, `results/docker-compose.yml` differs from the template by hand: render to `/tmp`,
    diff, and apply only `stop_grace_period: 20s` for `qa-server` and the `wss://` source in
    `CSP_CONNECT_SRC` of `qa-web`. Back up the file one level up first.
3.  Pull and recreate `qa-server`, which must ship together with `stop_grace_period`.
    `docker inspect qa-server --format '{{.Config.StopSignal}} {{.Config.StopTimeout}}'` must
    print `SIGTERM 20`. Check "After a server update".
4.  Pull and recreate `qa-web` with `--force-recreate`, in the same step as the CSP change, as
    the header is cached with the document. `curl -sI https://queer-augsburg.de/` must show
    `wss://api.queer-augsburg.de`. The test in `web/src/documents.test.ts` only sees the template.
5.  Grant yourself `UpdateDocuments`. Reload twice, open a document in the editor: the socket
    shows as 101 in the browser's network tab (traefik's access log says 0). Leave it idle for
    two minutes, type, `docker compose -p results restart qa-server`, and check that the text
    survives.
6.  Grant it to the others.

## The Postgres cutover

One short downtime moves the data from `qa-db` (MongoDB) to `qa-pg`. The migrator
(`migrate-from-mongo`, a binary of its own from `server/Dockerfile.migrate`, built by hand on
turing; CI compiles and tests it) reads a `mongodump` directory, writes Postgres as `qa_app`,
reads every row back through the server's own code and prints the counts and digests of both
sides; it ends with `MIGRATION VERIFIED …` or it does not. It prints counts, names of
collections and fields, rule names and digests, never a value of any field.

**What going back costs.** Mongo is not written after day step 2. Until the new server has
started (day step 5), going back loses nothing (R1). From then on every write the server takes
(meetings, places, documents and their versions, members, users) exists only in Postgres. R2
keeps it in a dump and lists which collections it changed, but Mongo does not get it, and the
board has to enter it again by hand: no tool moves data from Postgres back to Mongo. So the
decision whether to stay falls in the hours after step 7, not in the 14 days `qa-db` is kept.
The volume `qa-pg` with those writes is removed only by "Trying again", and only after R2's
dump of it passed its restore check and step 8 uploaded it.

On turing everything happens in `/root/qa-cutover` (mode 700): the checkout of the cutover
commit (`src`), the files rendered from it (`staged`), the state to go back to
(`pre-postgres`), and the migrator's configurations and reports. Every block is meant to be
pasted as it is; only P3 takes a value, the short sha. Every block runs in bash through
`ssh root@turing 'bash -s'`, except the two that run on your machine in a checkout of the
cutover commit: P6's API comparison and day step 7. Every block stops at the first failing
command (`set -euo pipefail`): a block for turing sets it in its first line, P1's block in
the script it sends (`pin-mongo-server.sh`), and the two blocks on your machine in a subshell,
`( set -euo pipefail` … `)`, which stops the same way pasted into bash or zsh and leaves your
shell open. The one exception is P4's comparison, which has to print every `diff` even
though each exits 1 on the expected differences.

### Before the day

**The order is fixed: P1, then the merge (P2), then the rest.** From the merge on, CI pushes
the Postgres build as `:latest`, and production's compose names the server without a tag until
day step 3 ("Server image"). Merging before P1 has printed `PINNED` lets the next pull and `up`
start the Postgres build on the Mongo config, and the API is down.

P1. Pin the running server to its own image, **before the cutover commit is merged to
`main`**. It needs nothing of that commit on turing, only today's compose and the running
server: the script is sent from your machine, from a checkout of the cutover branch.

```sh
ssh root@turing 'bash -s' <deployment/pin-mongo-server.sh
```

In this order, each check stopping it before the next action (the comment at the top of
`pin-mongo-server.sh` has the details):

1.  `results/docker-compose.yml` names the server once without a tag, and the running
    `qa-server` was created from it (compose's config hash), so recreating it changes nothing
    but the image line.
2.  The running `qa-server` is the Mongo build: the `/config.yml` it mounts has a `mongodb://`
    `db.url`, and it answers 200 on `/api/meetings_overview/`, which reads the database. The
    Postgres build connects to the database before it listens and, with a `mongodb://` URL,
    exits with status 1 (`Error: connecting to the database`, measured against `mongo:7.0`),
    so nothing would answer: a server already swapped is never saved as the way back.
3.  Its image, by the container's image id (never by a tag a pull may have moved), is tagged
    `:pre-postgres`, and its registry digest recorded.
4.  `/root/qa-cutover/pre-postgres` (mode 700) gets copies of today's compose, config and
    `.env`, `server-image.txt` (image id and digest) and `docker-compose.rollback.yml`: today's
    compose with the server pinned to that digest. R1 installs it again.
5.  That file becomes the live `results/docker-compose.yml`; `config --images` must name the
    digest; `qa-server` is recreated from it (a few seconds without API, as in a deploy) and
    must run the same image id and answer again.

The last line is `PINNED firstdorsal/queer-augsburg-server@sha256:…`. Any time later, without
changing anything: `ssh root@turing 'bash -s -- --check' <deployment/pin-mongo-server.sh`
prints the same line while the live compose pins that digest and `qa-server` runs that image.
A stop (`STOP: …`) and what it means:

-   `… already pins the server to a digest` or `… pre-postgres exists from an earlier run`: P1
    has run; `--check` says whether the pin still holds. Never delete `pre-postgres`, it is the
    way back.
-   `… lines 'image: firstdorsal/queer-augsburg-server' without a tag, expected 1: the server's
    image line was edited by hand` (or `compose does not resolve the server …`): nothing was
    changed. `docker inspect qa-server --format '{{.Config.Image}}'` prints the name the
    running container was created with. If that is `firstdorsal/queer-augsburg-server`, the
    file was edited after the last `up`: put the line back as `image:` plus that name and run
    P1 again. If it is anything else, production runs a setup this runbook does not know; do
    not merge before that is understood.
-   `… was not created from today's docker-compose.yml`: the file was edited after the last
    `up` (or compose was updated since and hashes the same file differently), and recreating
    the server would apply that difference too. Find the edit (a backup one level up, "The
    first rollout"), undo it or apply it on purpose with
    `docker compose -p results up -d --no-deps qa-server` while `:latest` is still the Mongo
    build (before the merge), and run P1 again.
-   `… not running steadily`, `… not mongodb://`, `… answered no 200`: the running server is
    not a healthy Mongo build, so there is nothing to save as the way back. Do not merge; find
    out why (`docker logs qa-server`).

P2. Merge the cutover commit to `main`, only after P1 printed `PINNED` (and `--check` still
does), and wait until its `docker-build-server` job is green. `:latest` is the Postgres build
from now on; the pin keeps the server where it is, also against a pull of every service
(`update-containers.sh`, a web deploy) followed by `up`.

P3. A checkout of the cutover commit and the files rendered from it with production's
`config.yml`. `<short sha>` is the commit merged in P2 (the first 8 characters, as CI tags the
image). `qa-web` stays as it is.

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
SHA=<short sha>
REPO=/mnt/alpha/manifest/server/public/queer-augsburg
W=/root/qa-cutover
mkdir -p "$W" && chmod 700 "$W"
git -C "$REPO" fetch origin
git -C "$REPO" worktree add --detach "$W/src" "$SHA"
[ "$(git -C "$W/src" rev-parse --short=8 HEAD)" = "$SHA" ]
echo "$SHA" >"$W/sha"
bash "$W/src/deployment/render.sh" "$W/staged" "$REPO/deployment/config.yml"
EOF
```

turing's own checkout keeps its commit and its local edits; only `git fetch` touches it.

P4. Compare the rendered files with production, the whole config directory and the compose
file as compose reads it:

```sh
ssh root@turing 'bash -s' <<'EOF'
D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
W=/root/qa-cutover
cd "$D/results" || exit 1
diff -ru config "$W/staged/config"
diff -r email-templates "$W/staged/email-templates"
diff -r data "$W/staged/data"
diff -u <(docker compose -p results config --no-interpolate) \
    <(docker compose -p results -f "$W/staged/docker-compose.yml" --project-directory . config --no-interpolate)
# What was compared, for day step 3: a checksum of each file it replaces and copies.
find "$D/results/docker-compose.yml" "$D/results/config" "$W/staged/docker-compose.yml" "$W/staged/config" \
    -type f -exec sha256sum {} + | sort -k 2 >"$W/p4-compared.sha256"
EOF
```

The expected differences, and nothing else:

-   `config/`: `pg-init.sql` is new; `ofelia.conf` gains the `backup-qa-pg` job;
    `qa-server.yml` has `db.url: postgres://qa_app:$POSTGRES_APP_PASSWORD@qa-pg:5432/queer-augsburg`
    instead of the `mongodb://` one.
-   compose: the service `qa-pg`, and the volume and network `qa-pg`; `qa-server` runs
    `firstdorsal/queer-augsburg-server:${QA_SERVER_IMAGE_TAG:?…}` instead of the digest P1
    pinned, is on network `qa-pg` instead of `qa-db`, gets `POSTGRES_APP_PASSWORD` instead of
    `MONGODB_ROOT_PASSWORD` and `depends_on: qa-pg` (healthy); `qa-ofelia` also depends on
    `qa-pg`.

Any other difference is an edit made by hand in production (as in "The first rollout"):
make the same edit in `/root/qa-cutover/staged/` and run P4 again until only the expected
differences are left. Day step 3 copies these files over production, and only while every
one of them, live and staged, is still what the last P4 compared
(`/root/qa-cutover/p4-compared.sha256`, checksums only). So after any change to them, by
hand or by a step of this runbook (day step 2's stop-settings fix), run P4 again and read
its differences again.

P5. The passwords, the server's tag and the images. `add-postgres-secrets.sh` adds
`POSTGRES_PASSWORD_QA` and `POSTGRES_APP_PASSWORD_QA` (64 random letters and digits) and
changes no other line; **never run `createSecrets.sh` here**, it would replace every secret,
and it refuses an existing `.env` now. The new lines are unused until day step 3. The migrator
image is built from the checkout and tagged with the commit.

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
W=/root/qa-cutover
SHA=$(cat "$W/sha")
S=$W/src/deployment
cd "$D/results"
bash "$S/add-postgres-secrets.sh" .env
bash "$S/set-server-image.sh" .env "$SHA"
docker pull "firstdorsal/queer-augsburg-server:$SHA"
[ "$(docker image inspect --format '{{.Id}}' "firstdorsal/queer-augsburg-server:$SHA")" != \
  "$(docker image inspect --format '{{.Id}}' firstdorsal/queer-augsburg-server:pre-postgres)" ]
docker compose -p results config -q
docker compose -p results -f "$W/staged/docker-compose.yml" --project-directory . config -q
(cd "$W/src/server" && docker build -f Dockerfile.migrate -t "qa-migrate:$SHA" .)
EOF
```

For another commit (merged to `main` like the first; the pin holds): P3 with the new sha (after
`git -C /mnt/alpha/manifest/server/public/queer-augsburg worktree remove /root/qa-cutover/src`
and `rm -r /root/qa-cutover/staged`), P4, P5; P1 stays as it is.

P6. Rehearsal, as often as wanted, without downtime. It runs the whole path on a copy: a
fresh dump, a throwaway Postgres created from the same image and init script as `qa-pg`
(`qa-pg` itself is created on the day, from an empty volume), the migrator twice and its
`verify`, the owner check, a backup with a restore check, and the new server image started on
the result. The server keeps running meanwhile, so a write between the dump and the count makes
the migrator refuse the counts: run P6 again.

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
W=/root/qa-cutover
SHA=$(cat "$W/sha")
S=$W/src/deployment
cd "$D/results"
R=rehearsal-$(date +%Y%m%d-%H%M)
echo "$R" >"$W/rehearsal"
env_value() { sed -n "s/^$1=//p" .env; }
migrator() { # <postgres container, also its network> <migrate|verify> <config>
    DATABASE_URL="postgres://qa_app:$(env_value POSTGRES_APP_PASSWORD_QA)@$1:5432/queer-augsburg" \
        docker run --rm --network "$1" -e DATABASE_URL -v qa-backup:/backup:ro \
        -v "$3:/migrate.yml:ro" "qa-migrate:$SHA" "$2" --config /migrate.yml
}

# The dump, in its own directory of the backup volume, then the live counts.
docker exec qa-db bash -c 'mongodump --host qa-db --port "${MONGODB_PORT_NUMBER:?}" --username root --password "$MONGODB_ROOT_PASSWORD" --authenticationDatabase admin --db queer-augsburg --out "/backup/$0"' "$R"
bash "$S/migrate-config.sh" qa-db "$R" >"$W/$R.migrate.yml"

# A throwaway Postgres as qa-pg is set up, data in memory only.
docker network create qa-pg-rehearsal
POSTGRES_PASSWORD=$(env_value POSTGRES_PASSWORD_QA) POSTGRES_APP_PASSWORD=$(env_value POSTGRES_APP_PASSWORD_QA) \
docker run -d --name qa-pg-rehearsal --network qa-pg-rehearsal --tmpfs /var/lib/postgresql \
    --shm-size 256m --security-opt no-new-privileges:true \
    -e POSTGRES_DB=queer-augsburg -e POSTGRES_USER=qa_owner -e POSTGRES_PASSWORD -e POSTGRES_APP_PASSWORD \
    -e POSTGRES_INITDB_ARGS='--locale-provider=builtin --builtin-locale=C.UTF-8 --encoding=UTF8 --data-checksums' \
    -v "$W/staged/config/pg-init.sql:/docker-entrypoint-initdb.d/10-roles.sql:ro" \
    postgres:18.6-alpine
for _ in $(seq 120); do
    docker exec qa-pg-rehearsal pg_isready -q -h 127.0.0.1 -U qa_owner -d queer-augsburg && break
    sleep 1
done
docker exec qa-pg-rehearsal pg_isready -h 127.0.0.1 -U qa_owner -d queer-augsburg

# Twice, then verify: the second run changes nothing and ends on the same line.
migrator qa-pg-rehearsal migrate "$W/$R.migrate.yml" | tee "$W/$R.report-1.txt"
migrator qa-pg-rehearsal migrate "$W/$R.migrate.yml" | tee "$W/$R.report-2.txt"
if grep -E 'inserted=[1-9]|updated=[1-9]' "$W/$R.report-2.txt"; then
    echo "REHEARSAL FAILED: the second run changed rows"
    exit 1
fi
[ "$(tail -n 1 "$W/$R.report-1.txt")" = "$(tail -n 1 "$W/$R.report-2.txt")" ]
migrator qa-pg-rehearsal verify "$W/$R.migrate.yml" | tee "$W/$R.report-verify.txt"

# qa_app owns the schema; a backup restores and equals the database.
docker exec -i qa-pg-rehearsal psql -X -U qa_owner -d queer-augsburg <"$S/pg-owner-check.sql"
docker exec qa-pg-rehearsal sh -c 'pg_dump -Fc -U qa_owner -d queer-augsburg -f /tmp/rehearsal.pgdump'
docker exec -i qa-pg-rehearsal sh -s -- /tmp/rehearsal.pgdump <"$S/pg-restore-check.sh"

# The new server on the copy, as qa_app; reachable only through the tunnel below.
sed 's#@qa-pg:5432/#@qa-pg-rehearsal:5432/#' "$W/staged/config/qa-server.yml" >"$W/$R.qa-server.yml"
grep -q '@qa-pg-rehearsal:5432/queer-augsburg$' "$W/$R.qa-server.yml"
INTEROSSEA=$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' qa-server | sed -n 's/^INTEROSSEA_INTERNAL_URL=//p')
POSTGRES_APP_PASSWORD=$(env_value POSTGRES_APP_PASSWORD_QA) \
docker create --name qa-server-rehearsal --network qa-pg-rehearsal \
    -e POSTGRES_APP_PASSWORD -e INTEROSSEA_INTERNAL_URL="$INTEROSSEA" -e MAIL_PASSWORD=unused \
    -v "$W/$R.qa-server.yml:/config.yml:ro" "firstdorsal/queer-augsburg-server:$SHA"
docker network connect qa-interossea-server qa-server-rehearsal
docker start qa-server-rehearsal
for _ in $(seq 60); do
    docker logs qa-server-rehearsal 2>&1 | grep 'Listening on' >/dev/null && break
    sleep 1
done
docker logs qa-server-rehearsal 2>&1 | grep 'Listening on'
echo "tunnel to: $(docker inspect --format '{{(index .NetworkSettings.Networks "qa-pg-rehearsal").IPAddress}}' qa-server-rehearsal):80"
EOF
```

Then, on your machine in a checkout of this commit, the API of the copy against the live one,
through a tunnel to the address printed last (the port from the registry, `ports` rule;
`alloc` gives the same port in every terminal of the checkout). In a second terminal, until
the comparison is done:
`ssh -N -L "127.0.0.1:$(port-registry alloc cutover-tunnel):<address>:80" root@turing`. Then:

```sh
( set -euo pipefail
    PORT=$(port-registry alloc cutover-tunnel)
    bash deployment/compare-api.sh capture /tmp/qa-rehearsal/live
    bash deployment/compare-api.sh capture /tmp/qa-rehearsal/copy "http://127.0.0.1:$PORT"
    bash deployment/compare-api.sh compare /tmp/qa-rehearsal/live /tmp/qa-rehearsal/copy
)
```

`identical` is the goal. `same content, other order` means entries with equal sort keys (meetings
starting at the same time) come in another order than on Mongo; the server keeps Mongo's order
(issue.md, "Orders of equal sort keys"), so this is a finding to resolve before the day, as is
`DIFFERS` unless a write reached the live server after the dump. Then clean up; the reports
stay, they hold no values:

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
W=/root/qa-cutover
R=$(cat "$W/rehearsal")
if ! [[ $R =~ ^rehearsal-[0-9]{8}-[0-9]{4}$ ]]; then
    echo "STOP: $W/rehearsal names no rehearsal ('$R'); nothing was removed"
    exit 1
fi
docker rm -f qa-server-rehearsal qa-pg-rehearsal
docker network rm qa-pg-rehearsal
docker exec qa-db rm -rf "/backup/${R:?}"
rm -f "$W/${R:?}.qa-server.yml"
EOF
```

On your machine, end the tunnel (Ctrl-C); after the last rehearsal give the port back with
`port-registry release cutover-tunnel`.

The report: `collections:` with the expected, source and target count and both digests of
every collection; `invariants:` (history entries, memberships, approved members, live
documents); `rules applied:` with how often each rule for old documents was used
(`missing_as_false`, `missing_or_null_as_empty`, `location_without_place_id`, `kept_in_extra`,
…); `warnings:`; `errors:` by collection, field and reason; and the last line,
`MIGRATION VERIFIED …` with the counts and one digest over everything, or `MIGRATION FAILED`.
The exit code is 0 only with the first.

`originalUsers._id dangling` counts archive snapshots of users that no longer exist; they are
kept. The other warning the data can carry is `meetings.place_id dangling`: a meeting whose
place does not exist. It is migrated as it is (readers use `location`); find and decide:
`SELECT _id FROM meetings m WHERE place_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM places p WHERE p._id = m.place_id)`.

An `unknown_field` error names a field of an old document nobody knew about. Decide whether
it may go, then list it under `ignored_fields` in the migrate.yml that `migrate-config.sh`
wrote (see `server/migrate.example.yml`; users' unknown fields go to `users.extra` instead and
never error), and use that file again on the day.

For debugging away from turing there is an anonymized copy of a dump: every personal value
replaced by generated mock data, ids, types, timestamps, counts and the references between
records kept, so it migrates like the original and prints the same rule counts. The tool
prints counts only. Before the clean-up, with the rehearsal's dump:

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
W=/root/qa-cutover
R=$(cat "$W/rehearsal")
if ! [[ $R =~ ^rehearsal-[0-9]{8}-[0-9]{4}$ ]]; then
    echo "STOP: $W/rehearsal names no rehearsal ('$R'); nothing was read"
    exit 1
fi
docker run --rm -v qa-backup:/backup:ro -v /root/qa-anon:/out --entrypoint /app/anonymize-dump \
    "qa-migrate:$(cat "$W/sha")" "/backup/$R" /out --database queer-augsburg
EOF
```

### The day

The site is down from step 2 to step 5. Have P1 to P6 done, the last rehearsal recent.

1.  Right before step 2. turing's Docker Compose must be the version the blocks of the
    cutover were tested with ("Versions"); an Arch update since then can have brought
    another one:

    ```sh
    ssh root@turing 'bash -s' <<'EOF'
    set -euo pipefail
    V=$(docker compose version --short 2>&1 || true)
    if [ "$V" != 5.1.3 ]; then
        echo "STOP: docker compose on turing is '$V', the cutover was tested with 5.1.3; nothing was changed"
        exit 1
    fi
    echo "docker compose $V, as tested"
    EOF
    ```

    `STOP: …` means: do not start the downtime. On your machine, run the two docker tests of
    "Versions" (`cutover-remove-server-docker.sh`, `pin-mongo-server-docker.sh`) with the
    release binary of that version as `COMPOSE`. Only if both pass, put that version into
    this block, into R1 and R2 ("Going back", which start with the same check) and into
    "Versions" (a commit, so the next paste has it), and paste the block again. If a test
    fails, the runbook does not hold for that compose: stay on Mongo until it is fixed; P1's
    pin holds meanwhile.

    Then on your machine: `bash deployment/compare-api.sh capture /tmp/qa-cutover/before`.
2.  P1's pin still holds (`PINNED`, so the server about to stop is the way back). Stop the
    server (rooms save on SIGTERM, "Documents"); the PWA keeps showing cached meetings, the API
    answers 502, nobody can log in. The container is removed, not only stopped: a stopped
    container with `restart: always` comes back when the Docker daemon restarts, and from day
    step 3 on its mounted config would already be the Postgres one. Every later start creates
    the server from the compose file (step 5, R1). Then the dump that the migrator reads and that stays as the
    record of the last Mongo state, and the counts, which are final now:

    ```sh
    ssh root@turing 'bash -s' <<'EOF'
    set -euo pipefail
    D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
    W=/root/qa-cutover
    S=$W/src/deployment
    cd "$D/results"
    bash "$S/pin-mongo-server.sh" --check
    if ! diff -u "$W/pre-postgres/docker-compose.rollback.yml" docker-compose.yml || ! diff -rq "$W/pre-postgres/config" config; then
        echo "STOP: results/ is not what P1 saved in $W/pre-postgres (above), it was edited since; nothing was stopped"
        exit 1
    fi
    STOP_SETTINGS=$(docker inspect qa-server --format '{{.Config.StopSignal}} {{.Config.StopTimeout}}')
    if [ "$STOP_SETTINGS" != "SIGTERM 20" ]; then
        echo "STOP: qa-server stops with '$STOP_SETTINGS', not 'SIGTERM 20': its rooms would not be saved; nothing was stopped"
        exit 1
    fi
    docker compose -p results rm -sf qa-server
    if docker container inspect qa-server >/dev/null 2>&1; then
        echo "STOP: a container qa-server still exists, it is not service qa-server of project results; nothing was dumped"
        exit 1
    fi
    C=cutover-$(date +%Y%m%d-%H%M%S)
    echo "$C" >"$W/cutover"
    docker exec qa-db bash -c 'mongodump --host qa-db --port "${MONGODB_PORT_NUMBER:?}" --username root --password "$MONGODB_ROOT_PASSWORD" --authenticationDatabase admin --db queer-augsburg --out "/backup/$0"' "$C"
    bash "$S/migrate-config.sh" qa-db "$C" >"$W/$C.migrate.yml"
    cat "$W/$C.migrate.yml"
    EOF
    ```

    `rm -sf` stops with SIGTERM and waits up to the container's `stop_grace_period` (20 s,
    which compose stored in the container when it created it; `rm` does not read the file),
    so the rooms are saved (up to 15 s, `ROOMS_SHUTDOWN_TIMEOUT`). A `kill`, or a `stop` with
    `-t` under those 15 s (`-t 0`, `-t 10`) before it, would lose them; a plain `docker stop`
    uses the stored 20 s as well. So before it stops anything the block reads what the live
    container has stored, as the Documents rollout did ("The first rollout", step 3): the
    server image's `STOPSIGNAL SIGTERM` and the template's `stop_grace_period: 20s`. `STOP:
    qa-server stops with '…'` comes before anything is changed, and the site is still up on
    Mongo: `SIGTERM <nil>` is a container created from a file without `stop_grace_period`,
    which docker stops after its default 10 s. The way on: in
    `/root/qa-cutover/pre-postgres/docker-compose.rollback.yml`, the file R1 installs, give
    `qa-server` the line `stop_grace_period: 20s` (and remove a `stop_signal:` line), then
    this block makes that file the live one and creates the server from it (a few seconds
    without API, as in P1). It must print `qa-server stops with 'SIGTERM 20'` and end with
    `PINNED …`:

    ```sh
    ssh root@turing 'bash -s' <<'EOF'
    set -euo pipefail
    D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
    W=/root/qa-cutover
    cd "$D/results"
    cp "$W/pre-postgres/docker-compose.rollback.yml" docker-compose.yml
    docker compose -p results up -d --no-deps --force-recreate qa-server
    echo "qa-server stops with '$(docker inspect qa-server --format '{{.Config.StopSignal}} {{.Config.StopTimeout}}')'"
    bash "$W/src/deployment/pin-mongo-server.sh" --check
    EOF
    ```

    Then P4 again (the live compose file changed, and day step 3 compares with P4's record)
    and the day from step 1.

    `STOP: results/ is not what P1 saved …` also comes before anything is changed: the live
    compose file (its difference shown) or a file of `config/` (named) was edited after P1.
    R1 puts P1's copies back, so such an edit would silently vanish in a rollback, and day
    step 3 would replace it. If the edit stays, make the same edit in
    `/root/qa-cutover/pre-postgres/` (`docker-compose.rollback.yml` or `config/`) and in
    `/root/qa-cutover/staged/`, then P4 again. If it goes, copy P1's file back
    (`cp /root/qa-cutover/pre-postgres/docker-compose.rollback.yml docker-compose.yml`, or the
    file from `pre-postgres/config/`); an edit of `qa-server` that was applied with an `up` is
    undone with the block above, of another service with
    `docker compose -p results up -d --no-deps <service>`. Then the day from step 1. `.env`
    is not compared: P5 added lines to it, R1 leaves it as it is, and no step copies it.

    `rm -sf` exits 0 also when no container of project `results` matches ("No stopped
    containers"), so the block checks that no `qa-server` is left before it dumps. `STOP: a
    container qa-server still exists …` means the container is not compose's `qa-server` of
    project `results` and `rm` did not touch it: if it ran, the site is still up on Mongo, and
    nothing was dumped or changed.
    `docker inspect qa-server --format '{{index .Config.Labels "com.docker.compose.project"}} {{index .Config.Labels "com.docker.compose.service"}}'`
    names its project and service; P1 checked both, so it was created again since. Do not go
    on before that is understood.

    If P1's check fails when the block is pasted first, nothing is stopped. **If the block
    fails after the `rm`** (`mongodump` or `migrate-config.sh`), the site is down and the old
    server is gone. Pasting the block again then changes nothing: it stops at its first
    check, as P1's check finds no `qa-server` (`STOP: qa-server does not run the image of
    …`). The way back is R1 ("Going back"): Mongo has not been written, so nothing is lost.
    Then find the cause, paste "Trying again" (no `qa-pg` exists yet, it changes nothing) and
    start again from step 1. Each attempt dumps into a directory of
    its own (`cutover-<date>-<time to the second>`, named in `/root/qa-cutover/cutover`); a
    failed attempt's stays in the backup volume and is not read again.

    `deployment/tests/cutover-remove-server-docker.sh` runs this block and the others of the
    day whole against stand-ins ("Versions"): with a foreign `qa-server` that runs or was
    created and never started, with a `qa-server` without `stop_grace_period` (then the fix
    above, and this block goes through) or with `SIGKILL`, with the compose file or the
    config edited since P1, with P1's check, `mongodump` or `migrate-config.sh` failing,
    pasted again after `mongodump` failed, and R1 and this block again after that.

    If the rehearsal needed `ignored_fields`, copy them into `/root/qa-cutover/<cutover>.migrate.yml` now.

3.  The new compose file and config (P4), and `qa-pg` from an empty volume. From here on
    the server is pinned by `QA_SERVER_IMAGE_TAG` (P5) instead of P1's digest:

    ```sh
    ssh root@turing 'bash -s' <<'EOF'
    set -euo pipefail
    D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
    W=/root/qa-cutover
    cd "$D/results"
    if docker volume inspect qa-pg >/dev/null 2>&1; then
        echo "STOP: the volume qa-pg exists, see 'Trying again' (Going back); nothing was changed"
        exit 1
    fi
    find "$D/results/docker-compose.yml" "$D/results/config" "$W/staged/docker-compose.yml" "$W/staged/config" \
        -type f -exec sha256sum {} + | sort -k 2 >"$W/day3-compared.sha256"
    if ! diff "$W/p4-compared.sha256" "$W/day3-compared.sha256"; then
        echo "STOP: the live or the staged files are not the ones P4 compared (checksums above); nothing was changed"
        exit 1
    fi
    cp "$W/staged/docker-compose.yml" docker-compose.yml
    cp -a "$W/staged/config/." config/
    docker compose -p results config -q
    docker compose -p results up -d --no-deps qa-pg
    for _ in $(seq 120); do
        docker exec qa-pg pg_isready -q -h 127.0.0.1 -U qa_owner -d queer-augsburg && break
        sleep 1
    done
    docker exec qa-pg pg_isready -h 127.0.0.1 -U qa_owner -d queer-augsburg
    docker exec qa-pg psql -X -U qa_owner -d queer-augsburg -tAc \
        "SELECT rolname FROM pg_roles WHERE rolname = 'qa_app' AND rolcanlogin AND NOT rolsuper" | grep -x qa_app
    EOF
    ```

    `pg_isready` goes over TCP: during the first start the image runs `pg-init.sql` on a server
    that listens on its socket only.

    The two checks before the copy change nothing when they stop. `STOP: the volume qa-pg
    exists` means an earlier attempt's `qa-pg` is left: R1 (the site is down since step 2),
    then "Trying again", then the day from step 1. `STOP: the live or the staged files are
    not the ones P4 compared` lists, by checksum, each file changed, added or removed since
    the last P4: P4 again, and when it shows only the expected differences, this block again;
    otherwise R1 and find the edit.

    If the block fails after them, at any line and whether `qa-pg` exists yet or not, go back
    with R1 as for step 2, then "Trying again" (it removes a `qa-pg` this block created and
    changes nothing when there is none), then start again from step 1. The test runs this
    block with `QA_SERVER_IMAGE_TAG` missing from `.env` (P5 not done): it stops at `config
    -q`, after the new files were copied and before `qa-pg` exists, and R1 goes back from
    there. It also runs it with an existing volume `qa-pg`, with staged files changed since
    P4, and with a `pg-init.sql` that creates no `qa_app`.
4.  The migrator as `qa_app`; anything but `MIGRATION VERIFIED` → R1. Then the owner check, and
    the backup job's command by hand with its restore check: nothing writes yet, so the dump
    must equal the database. The report goes next to the dump.

    ```sh
    ssh root@turing 'bash -s' <<'EOF'
    set -euo pipefail
    D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
    W=/root/qa-cutover
    SHA=$(cat "$W/sha")
    S=$W/src/deployment
    C=$(cat "$W/cutover")
    if ! [[ $C =~ ^cutover-[0-9]{8}-[0-9]{6}$ ]]; then
        echo "STOP: $W/cutover names no dump of day step 2 ('$C'); nothing was changed"
        exit 1
    fi
    cd "$D/results"
    DATABASE_URL="postgres://qa_app:$(sed -n 's/^POSTGRES_APP_PASSWORD_QA=//p' .env)@qa-pg:5432/queer-augsburg" \
        docker run --rm --network qa-pg -e DATABASE_URL -v qa-backup:/backup:ro \
        -v "$W/$C.migrate.yml:/migrate.yml:ro" "qa-migrate:$SHA" migrate --config /migrate.yml |
        tee "$W/$C.report.txt"
    docker exec -i qa-pg psql -X -U qa_owner -d queer-augsburg <"$S/pg-owner-check.sql"
    docker exec qa-pg sh -c 'pg_dump -Fc -U qa_owner -d queer-augsburg -f /backup/queer-augsburg.pgdump.part && mv -f /backup/queer-augsburg.pgdump.part /backup/queer-augsburg.pgdump'
    docker exec -i qa-pg sh -s -- /backup/queer-augsburg.pgdump <"$S/pg-restore-check.sh"
    docker exec -i qa-db sh -c 'cat >"/backup/$0/migration-report.txt"' "$C" <"$W/$C.report.txt"
    EOF
    ```

    Compare the `rules applied:` and `warnings:` with the last rehearsal: other numbers than
    the writes since then explain mean another dump.

    If the block fails at any line (with `set -o pipefail` a failing migrator fails it
    through `tee`), the server has not run: R1, "Trying again", then the day from step 1.
    Nothing is lost.
5.  The server, then `qa-ofelia`. From the server's start on, every write exists only in
    `qa-pg`. The block first records that in `/root/qa-cutover/server-started` ("Trying
    again" reads it) and drops the record of an earlier R2's dump, which no longer holds
    everything once the server runs again:

    ```sh
    ssh root@turing 'bash -s' <<'EOF'
    set -euo pipefail
    D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
    W=/root/qa-cutover
    cd "$D/results"
    date +%Y%m%d-%H%M%S >"$W/server-started"
    rm -f "$W/rollback-checked" "$W/rollback-uploaded"
    listening=no
    if docker compose -p results up -d --no-deps qa-server; then
        for _ in $(seq 120); do
            if docker logs qa-server 2>&1 | grep 'Listening on' >/dev/null; then
                listening=yes
                break
            fi
            sleep 1
        done
    fi
    if [ "$listening" != yes ]; then
        docker compose -p results rm -sf qa-server
        echo "STOP: qa-server did not listen within 120 s and was removed again, so it takes no writes; go back with R2, then R1"
        exit 1
    fi
    docker logs qa-server 2>&1 | grep 'Listening on'
    EOF
    ```

    Its last line is `Listening on …`. **If the block fails at any line, go back with R2,
    then R1** (never R1 alone: the server may have taken writes). A server that does not
    listen within 120 s is removed again (with SIGTERM, so it saves) and cannot start later
    by `restart: always`, so `STOP: qa-server did not listen …` leaves no server; R2 then
    finds none and goes on. A failure of `up` or of that removal can leave a server running,
    and R2 removes it first. The server's log goes with the container; P6 starts the same
    image on a copy and shows why it does not start.

    Then `qa-ofelia`, which reads its jobs only when it starts: without the recreate the new
    `backup-qa-pg` job never runs. The last line is `New job registered "backup-qa-pg" …`:

    ```sh
    ssh root@turing 'bash -s' <<'EOF'
    set -euo pipefail
    D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
    cd "$D/results"
    docker compose -p results up -d --no-deps --force-recreate qa-ofelia
    for _ in $(seq 60); do
        docker logs qa-ofelia 2>&1 | grep 'New job registered "backup-qa-pg"' >/dev/null && break
        sleep 1
    done
    docker logs qa-ofelia 2>&1 | grep 'New job registered "backup-qa-pg"'
    EOF
    ```

    If this one fails, the server runs on Postgres and keeps running; what is missing is
    `qa-ofelia` with the `backup-qa-pg` job (when the recreate itself failed, `qa-ofelia` and
    all its weekly jobs). Paste this block again; it recreates `qa-ofelia` only. If it keeps
    failing, `docker logs qa-ofelia` shows why, and `config/ofelia.conf` must have the job
    (P4); until it runs, step 8's upload is the only backup of Postgres. Going back stays R2,
    then R1, which recreates `qa-ofelia` with the old jobs.
6.  The site is back. Check "After a server update", and in addition: open a document in the
    editor, search a document, open the member list as admin. From here on, going back is R2.
7.  On your machine:

    ```sh
    ( set -euo pipefail
        bash deployment/compare-api.sh capture /tmp/qa-cutover/after
        bash deployment/compare-api.sh compare /tmp/qa-cutover/before /tmp/qa-cutover/after
    )
    ```

    `meetings_overview` (explicit range) compares byte for byte, the iCal feed byte for byte
    without its `DTSTAMP` lines (the render time, different on every request on either
    server), `get_meetings?t=Active` as a set of meetings plus `selected_total_count` and
    `last_updated` (its order depends on the time of the request). `identical` → stay.
    `same content, other order` or `DIFFERS` → R2, unless an edit explains it that was made
    after step 1's capture: until step 2's `rm` the site was up on Mongo, from step 5 on it is
    up on Postgres, and both take edits. The rehearsal showed `identical`, so anything else
    is new.
8.  After the downtime: the cutover dump, the migrator's report and the first Postgres dump to
    S3 now, not with the next weekly upload. This uploads the whole backup volume as the
    weekly job does and leaves its schedule alone (`send_backup` of `backup/src/backup_script.py`).
    The same block is the last step of going back with R2 (R2, R1, this): when R2's dump
    passed its restore check (`/root/qa-cutover/rollback-checked` names it), the block
    checks that the dump is in the backup volume, uploads, and only after an upload that
    exited 0 records that dump in `/root/qa-cutover/rollback-uploaded`, which "Trying again"
    requires:

    ```sh
    ssh root@turing 'bash -s' <<'EOF'
    set -euo pipefail
    W=/root/qa-cutover
    K=
    if [ -e "$W/rollback-checked" ]; then
        K=$(cat "$W/rollback-checked")
        if ! [[ $K =~ ^rollback-[0-9]{8}-[0-9]{6}$ ]] || ! docker exec qa-backup test -s "/backup/$K.pgdump"; then
            echo "STOP: $W/rollback-checked names '$K', and the backup volume has no such dump; nothing was uploaded"
            exit 1
        fi
    fi
    docker exec qa-backup python3 -c 'import sys; sys.path.insert(0, "/app"); import backup_script; sys.exit(0 if backup_script.send_backup() else 1)'
    if [ -n "$K" ]; then
        echo "$K" >"$W/rollback-uploaded"
        echo "uploaded with $K.pgdump"
    fi
    EOF
    ```

    Exit 0 is an upload; check that the archive is in the bucket (after R2: that it holds
    `rollback-….pgdump`). A failing upload records nothing: find the cause
    (`docker logs qa-backup`, the bucket's credentials in `.env`) and paste the block again.
9.  After the first scheduled run of `backup-qa-pg` (`@weekly` on turing): the job ran without
    a failure, the dump is newer than the cutover, and it restores (while the server runs, so
    with `--live-may-differ`):

    ```sh
    ssh root@turing 'bash -s' <<'EOF'
    set -euo pipefail
    S=/root/qa-cutover/src/deployment
    docker logs qa-ofelia 2>&1 | grep '"backup-qa-pg"' | tail -n 3
    docker exec qa-pg stat -c '%y' /backup/queer-augsburg.pgdump
    docker exec -i qa-pg sh -s -- /backup/queer-augsburg.pgdump --live-may-differ <"$S/pg-restore-check.sh"
    EOF
    ```

    The weekly S3 upload after that carries it; check one archive.

### Going back

R1. Before step 5 started the server: nothing is lost. This is the way back from any point
after step 2's `rm` until step 5's first block, also when step 2, 3 or 4 failed, and with or
without `qa-pg`. From step 5's first block on, R2 comes first, then R1. The old compose file
(the server pinned to the old image's digest) and config back, the old server and
`qa-ofelia` with its old jobs, `qa-pg` stopped with its volume kept and without its restart
policy; no other service is touched (`--no-deps`). `qa-pg` mounts `config/pg-init.sql`,
which R1 removes: with `restart: always` the daemon would start it again at its next start
(a reboot), find the file missing and create a directory in its place (measured), which
would break R1 pasted again; with `restart: no` it stays stopped until R2 or "Trying again":

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
V=$(docker compose version --short 2>&1 || true)
if [ "$V" != 5.1.3 ]; then
    echo "STOP: docker compose on turing is '$V', the cutover was tested with 5.1.3; nothing was changed"
    exit 1
fi
D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
W=/root/qa-cutover
cd "$D/results"
cp "$W/pre-postgres/docker-compose.rollback.yml" docker-compose.yml
cp -a "$W/pre-postgres/config/." config/
rm -f config/pg-init.sql
diff -r "$W/pre-postgres/config" config
docker compose -p results config -q
docker compose -p results up -d --no-deps --force-recreate qa-server qa-ofelia
if docker container inspect qa-pg >/dev/null 2>&1; then
    docker update --restart no qa-pg >/dev/null
    docker stop qa-pg
fi
for _ in $(seq 60); do
    docker logs qa-server 2>&1 | grep 'Listening on' >/dev/null && break
    sleep 1
done
docker logs qa-server 2>&1 | grep 'Listening on'
bash "$W/src/deployment/pin-mongo-server.sh" --check
EOF
```

The last line is P1's `PINNED …` again: the live compose pins the old image's digest and
`qa-server` runs exactly that image. If the local image is gone, compose pulls exactly it by
its digest. The old server continues on Mongo where it stopped. `.env` keeps the new
lines; nothing old reads them. Then "Trying again" before the next attempt.

Where R1 stops instead, and the way on. In each case the site is down, Mongo has not been
written since step 2, and R1 can be pasted again once the cause is fixed; it ends with the
same check:

-   At `diff -r` (it names a file, `Only in config: …`): a file in `config/` that P1's copy
    does not have, other than `pg-init.sql`. The old compose file and config are live, no
    container has changed. Move the file out of `config/`, one level up as in "The first
    rollout" (`mv config/<file> ../<file>.cutover`), then R1 again.
-   At `config -q` or `up`: compose's message names the cause (a file it cannot read, an
    image it cannot pull, the daemon). The old files are live; `up` may have recreated one
    of the two services. Fix the cause, then R1 again.
-   After its wait (the `grep` prints nothing, no `PINNED`): the old server runs from the
    old files but does not listen. `docker logs qa-server` says why (it reads `qa-db`:
    `docker ps` shows whether that runs). Fix that, then R1 again.
-   At P1's check (`STOP: …`, the last line): the old files are live and a server runs, but
    not the image P1 recorded, or not from the pinned file. Find out why before anything
    else (`docker inspect qa-server --format '{{.Image}}'` against
    `/root/qa-cutover/pre-postgres/server-image.txt`), then R1 again: it recreates the old
    server once more (a few seconds without API).

What R1 replaces, and why that is never more than it should: it copies P1's compose file and
config over the live ones and removes `config/pg-init.sql`, so it undoes every change to
them since P1. Day step 2 stops unless the live files are exactly P1's copies, and day step
3 copies only while the live and the staged files are what P4 compared. So until R1 the live
files changed only by day step 3's copy, unless someone edited them after day step 3 (during
the downtime, or after step 5 while the decision is open): R1 undoes such an edit too, which
is what going back to the Mongo setup P1 saved means; make it again afterwards if it is
still wanted. A file R1 would leave behind stops it at `diff -r`. `.env` is not touched (P5's
lines stay, unused). Of the containers only `qa-server` and `qa-ofelia` are recreated and
`qa-pg` stopped: `--no-deps` keeps compose from converging any other service to the old file
(in production the files define them alike, P4). The test checks each of these after every
R1.

R1 and R2 start with the compose check of day step 1: these blocks and P1's pin were tested
with that compose only. Its `STOP: docker compose on turing is …` comes before anything is
changed (what runs keeps running, R2's server too); then do what day step 1 says for that
version before going back.

R2. From step 5's first block on, also when step 5 failed at any line: everything the server
wrote since is lost for the site. First the server is removed and what it wrote kept: a dump
that restores, then the migrator's `verify` against the cutover dump (the collections whose
target count or digest differ are the ones changed on Postgres, and the dump holds the rows
the board has to enter again). Then R1, then step 8's block, which uploads the dump; only
then does "Trying again" remove the volume `qa-pg`.

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
V=$(docker compose version --short 2>&1 || true)
if [ "$V" != 5.1.3 ]; then
    echo "STOP: docker compose on turing is '$V', the cutover was tested with 5.1.3; nothing was changed"
    exit 1
fi
D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
W=/root/qa-cutover
SHA=$(cat "$W/sha")
S=$W/src/deployment
C=$(cat "$W/cutover")
if ! [[ $C =~ ^cutover-[0-9]{8}-[0-9]{6}$ ]]; then
    echo "STOP: $W/cutover names no dump of day step 2 ('$C'); nothing was changed"
    exit 1
fi
cd "$D/results"
docker compose -p results rm -sf qa-server
if docker container inspect qa-server >/dev/null 2>&1; then
    echo "STOP: a container qa-server still exists, it is not service qa-server of project results; nothing was dumped"
    exit 1
fi
# After R1 qa-pg is stopped, without its restart policy, and its config/pg-init.sql is gone.
if [ ! -e config/pg-init.sql ]; then
    cp "$W/staged/config/pg-init.sql" config/pg-init.sql
fi
docker update --restart always qa-pg >/dev/null
docker start qa-pg >/dev/null
for _ in $(seq 120); do
    docker exec qa-pg pg_isready -q -h 127.0.0.1 -U qa_owner -d queer-augsburg && break
    sleep 1
done
docker exec qa-pg pg_isready -h 127.0.0.1 -U qa_owner -d queer-augsburg
K=rollback-$(date +%Y%m%d-%H%M%S)
if docker exec qa-pg test -e "/backup/$K.pgdump"; then
    echo "STOP: /backup/$K.pgdump exists already; paste R2 again"
    exit 1
fi
docker exec qa-pg sh -c 'pg_dump -Fc -U qa_owner -d queer-augsburg -f "/backup/$0.pgdump"' "$K"
docker exec -i qa-pg sh -s -- "/backup/$K.pgdump" <"$S/pg-restore-check.sh"
echo "$K" >"$W/rollback-checked"
DATABASE_URL="postgres://qa_app:$(sed -n 's/^POSTGRES_APP_PASSWORD_QA=//p' .env)@qa-pg:5432/queer-augsburg" \
    docker run --rm --network qa-pg -e DATABASE_URL -v qa-backup:/backup:ro \
    -v "$W/$C.migrate.yml:/migrate.yml:ro" "qa-migrate:$SHA" verify --config /migrate.yml |
    tee "$W/$K.verify.txt" || true
EOF
```

`RESTORE CHECK PASSED: the dump restores and equals the live database` comes before the
migrator's output, and only after it does R2 record the dump in
`/root/qa-cutover/rollback-checked`. The migrator's `verify` fails after writes
(`MIGRATION FAILED`), which is expected and does not fail the block; its report is in
`/root/qa-cutover/rollback-….verify.txt`.

The `STOP` after `rm -sf` is the one of day step 2: the container `qa-server` is not
compose's, it was not touched, and nothing was dumped; find out where it came from before R1.

If R2 fails at another line (`pg_isready`, `pg_dump`, `RESTORE CHECK FAILED`), the server is
removed already and the site is down, and `qa-pg` with its volume holds every write,
untouched. No dump was recorded, so "Trying again" refuses to remove them. Paste R2 again
(every run dumps into a file of its own). If it keeps failing, R1 brings the site back on
Mongo, and the writes stay in the volume `qa-pg` only; find the cause, then R2 again. R2
then starts `qa-pg` again, and it also removes the old server R1 started (a stop as in a
deploy; Mongo keeps what that server wrote), so R1 follows it again, then step 8. For that
start R2 puts back `config/pg-init.sql` (only read on an empty volume, so its content does
not matter here) and `qa-pg`'s restart policy, which R1 took.

Trying again, after R1 (and after R2 and step 8, when the server ran): the volume `qa-pg`
must be empty for day step 3, and P1 stays as it is (R1 put its pin back). Paste this before
every new attempt; with no volume `qa-pg` it changes nothing. It removes the container and
volume `qa-pg` when the server never ran on it (step 5's first block writes
`/root/qa-cutover/server-started`), and otherwise only when R2's dump passed its restore check
and step 8 uploaded exactly that dump since (`rollback-checked` and `rollback-uploaded` name
it; step 5 drops both when it starts the server again). That dump is in the backup volume
(`/backup/rollback-….pgdump`, not in `qa-pg`) and in that S3 archive.

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
W=/root/qa-cutover
if ! docker volume inspect qa-pg >/dev/null 2>&1; then
    echo "no volume qa-pg: nothing to remove"
    exit 0
fi
if [ -e "$W/server-started" ]; then
    CHECKED=$(cat "$W/rollback-checked" 2>/dev/null || true)
    UPLOADED=$(cat "$W/rollback-uploaded" 2>/dev/null || true)
    if [ -z "$CHECKED" ] || [ "$UPLOADED" != "$CHECKED" ]; then
        echo "STOP: the server ran on qa-pg, and no dump of it since passed R2's restore check and step 8's upload (checked '$CHECKED', uploaded '$UPLOADED'); nothing was removed"
        exit 1
    fi
    echo "qa-pg is in /backup/$CHECKED.pgdump, restore-checked and uploaded"
fi
docker rm -f qa-pg
docker volume rm qa-pg
rm -f "$W/server-started" "$W/rollback-checked" "$W/rollback-uploaded"
EOF
```

`STOP: the server ran on qa-pg …` means R2 has not passed since the server last ran, or step
8 has not uploaded that dump since: R2 (it removes the old server R1 started, so R1 again
after it), step 8, then this block again. `server-started` is written only by step 5's first
block, so a server started on `qa-pg` another way (an `up` by hand while the new compose file
is live) is not seen: from day step 3 until R1, start nothing of project `results` by hand.

Then P6 (and P3, P4, P5 for a new commit) and the day from step 1.

### After the window

`qa-db` stays 14 days, connected to nothing, its weekly dump job still running. Then one
commit removes from the template the service `qa-db`, its volume and network, `qa-db` from
`depends_on` of `qa-ofelia`, the `backup-qa-db` job of `config/ofelia.conf` and the `qa-db-uri`
of `admin.yml`. `mongodb/` stays: it also builds `qa-interossea-db`.

**Not in this release: the `migration_hashes` table (a migration), the `mongo-source` feature
with `server/Dockerfile.migrate` and the feature's CI steps.** They go with the release of the
own login's "After the window" ("The own login"): the own login's "Going back" parks the row of
every migration after `0001`, and `abandon` then drops what the own login's migrations made and
leaves every parked row parked. The migration that drops `migration_hashes`, applied before
then, would have its row parked with the others and never put back after an `abandon`: the
table gone, and no row in `_sqlx_migrations` that says so. And the own login's
`import-login-emails`, which brings the login emails over from Interossea, is a binary of the
feature, built from `server/Dockerfile.migrate`. Only if the owner gives the own login up before
its O0 do they go in this release (giving it up later needs a plan of its own: the blocks below
follow the own login's state on turing).

**When, against the own login** (whose blocks keep their state in `/root/qa-own-auth`): this
release runs on turing before the own login's O0 or after its day step 1, never in between. A
render from the template names `qa-web` by the plain line `ghcr.io/firstdorsal/queer-augsburg-web`
(`:latest`), and a commit without the own login renders neither the `auth:` block of
`qa-server.yml`, nor its passkey `permissions-policy` in `qa-web.yml`, nor its two priority-1
routers. From O0 on `qa-web` is pinned (O0's digest, from day step 6 on the release's
`:<short sha>` or a web update's), and from day step 1 on the live files have those three.
Copied over them, such a render unpins `qa-web`, and the next `update-containers.sh` (pull
every service, then `up`) brings whatever `main` built last: from the own login's merge until
day step 6 a bundle that fails every login against the old server, after it web builds nobody
deployed on purpose. It would also take away the new server's `auth:` (it refuses to start
without it at its next restart) and block passkeys by the header. Between O0 and day step 1, O1
renders the own login's release from its own commit, O2 records checksums of the live files,
and day step 1 copies the release's files over them: a release in between comes back undone
(`qa-db` back in the compose file, when the own login's release commit is the older one) or
stops day step 1. So the blocks below refuse while `/root/qa-own-auth/web-image` (O0) exists
without `/root/qa-own-auth/pre-own-auth` (day step 1); from day step 1 on they refuse a commit
without the own login (render from its release commit or a later one); and they carry the live
`qa-web` image line, whichever it is, into the staged compose file and refuse to copy one that
would change `qa-web`'s image. From this release on, every release the own login checks out
(O1, also for a new release commit) must contain it, or O2 shows `qa-db` back.

On turing, a checkout of the release commit (`<short sha>`, the first 8 characters, as CI tags
the images) and its files rendered with production's `config.yml` (as P3), with `qa-web`'s
live image line in the staged compose file:

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
SHA=<short sha>
REPO=/mnt/alpha/manifest/server/public/queer-augsburg
A=/root/qa-cutover/after-window
OA=/root/qa-own-auth
cd /mnt/alpha/manifest/server/public/queer-augsburg/deployment/results
if [ -e "$A" ]; then
    echo "STOP: $A exists from an earlier run; to render again, remove the checkout (git -C $REPO worktree remove $A/src) and $A; nothing was changed"
    exit 1
fi
if [ -e "$OA/web-image" ] && [ ! -e "$OA/pre-own-auth" ]; then
    echo "STOP: the own login is between its O0 and its day step 1 ($OA/web-image, no $OA/pre-own-auth): this release waits until day step 1 has run; nothing was changed"
    exit 1
fi
# qa-web's image as it runs: the plain name, a short-sha tag or O0's digest, at any indentation.
LINES=$(grep -cE '^ *image: ghcr\.io/firstdorsal/queer-augsburg-web(:[0-9a-f]{8}|@sha256:[0-9a-f]{64})?$' docker-compose.yml || true)
if [ "$LINES" != 1 ]; then
    echo "STOP: docker-compose.yml has $LINES image lines of qa-web, not 1; nothing was changed"
    exit 1
fi
WEB=$(sed -n -E 's#^ *image: (ghcr\.io/firstdorsal/queer-augsburg-web(:[0-9a-f]{8}|@sha256:[0-9a-f]{64})?)$#\1#p' docker-compose.yml)
git -C "$REPO" fetch origin
mkdir -p "$A"
git -C "$REPO" worktree add --detach "$A/src" "$SHA"
[ "$(git -C "$A/src" rev-parse --short=8 HEAD)" = "$SHA" ]
bash "$A/src/deployment/render.sh" "$A/staged" "$REPO/deployment/config.yml"
if [ -e "$OA/pre-own-auth" ] && ! { grep -q '^auth:' "$A/staged/config/qa-server.yml" &&
    grep -qF 'publickey-credentials-create=(self)' "$A/staged/config/qa-web.yml" &&
    grep -q 'qa-accounts-server-legacy' "$A/staged/docker-compose.yml"; }; then
    echo "STOP: the own login is live and commit $SHA does not have it: render from its release commit or a later one; nothing was changed"
    exit 1
fi
LINES=$(grep -cE '^ *image: ghcr\.io/firstdorsal/queer-augsburg-web$' "$A/staged/docker-compose.yml" || true)
if [ "$LINES" != 1 ]; then
    echo "STOP: the staged compose file has $LINES image lines 'ghcr.io/firstdorsal/queer-augsburg-web', not 1; nothing was changed"
    exit 1
fi
sed -i -E "s#^( *image: )ghcr\\.io/firstdorsal/queer-augsburg-web\$#\\1$WEB#" "$A/staged/docker-compose.yml"
LIVE_WEB=$(docker compose -p results config --images qa-web)
STAGED_WEB=$(docker compose -p results -f "$A/staged/docker-compose.yml" --project-directory . config --images qa-web)
if [ "$LIVE_WEB" != "$WEB" ] || [ "$STAGED_WEB" != "$WEB" ]; then
    echo "STOP: compose names qa-web '$LIVE_WEB' live and '$STAGED_WEB' staged, not '$WEB'; nothing was changed"
    exit 1
fi
echo "$SHA" >"$A/sha"
echo "AFTER THE WINDOW $SHA RENDERED, QA-WEB STAYS ON $WEB"
EOF
```

A `STOP` before the checkout changes nothing. One after it (a commit without the own login,
a staged compose file without one plain web line, compose naming another web) leaves the
checkout and `staged` in `/root/qa-cutover/after-window`, nothing in `results/`: the next run
stops on that directory and says how to remove it.

The compare, as P4 (it prints every `diff`, so it does not stop at the first one), and what it
compared, for the copy:

```sh
ssh root@turing 'bash -s' <<'EOF'
D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
A=/root/qa-cutover/after-window
cd "$D/results" || exit 1
diff -ru config "$A/staged/config"
diff -r email-templates "$A/staged/email-templates"
diff -r data "$A/staged/data"
diff -u <(docker compose -p results config --no-interpolate) \
    <(docker compose -p results -f "$A/staged/docker-compose.yml" --project-directory . config --no-interpolate)
find "$D/results/docker-compose.yml" "$D/results/config" "$A/staged/docker-compose.yml" "$A/staged/config" \
    -type f -exec sha256sum {} + | sort -k 2 >"$A/compared.sha256" &&
    echo "COMPARED: read every diff above"
EOF
```

The expected differences, and nothing else: the compose file loses the service `qa-db`, its
volume and network, and `qa-db` from `depends_on` of `qa-ofelia`; `config/ofelia.conf` loses
the `backup-qa-db` job; `qa-web.yml`'s `style-src` is `'self'` alone if the live copy still has
the two `sha256-…` hashes (rendered from `1f60178`; `824cc4e` dropped them from the template).
`qa-web`'s image line is the same on both sides, and after the own login's day step 1 its
`auth:` block, `permissions-policy` and routers are too. Anything else was edited on turing by
hand: make the same edit in `/root/qa-cutover/after-window/staged/` and compare again.

The copy, only while every file, live and staged, is still what the compare recorded, and
never one that changes `qa-web`'s image:

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
D=/mnt/alpha/manifest/server/public/queer-augsburg/deployment
A=/root/qa-cutover/after-window
OA=/root/qa-own-auth
cd "$D/results"
if [ -e "$OA/web-image" ] && [ ! -e "$OA/pre-own-auth" ]; then
    echo "STOP: the own login is between its O0 and its day step 1 ($OA/web-image, no $OA/pre-own-auth): this release waits until day step 1 has run; nothing was changed"
    exit 1
fi
find "$D/results/docker-compose.yml" "$D/results/config" "$A/staged/docker-compose.yml" "$A/staged/config" \
    -type f -exec sha256sum {} + | sort -k 2 >"$A/copy-compared.sha256"
if ! diff "$A/compared.sha256" "$A/copy-compared.sha256"; then
    echo "STOP: the live or the staged files are not the ones the compare compared (checksums above): compare again; nothing was changed"
    exit 1
fi
LIVE_WEB=$(docker compose -p results config --images qa-web)
STAGED_WEB=$(docker compose -p results -f "$A/staged/docker-compose.yml" --project-directory . config --images qa-web)
if [ "$STAGED_WEB" != "$LIVE_WEB" ]; then
    echo "STOP: the staged compose file would change qa-web's image from '$LIVE_WEB' to '$STAGED_WEB'; nothing was changed"
    exit 1
fi
cp "$A/staged/docker-compose.yml" docker-compose.yml
cp -a "$A/staged/config/." config/
docker compose -p results config -q
[ "$(docker compose -p results config --images qa-web)" = "$LIVE_WEB" ]
echo "AFTER THE WINDOW FILES IN PLACE, QA-WEB ON $LIVE_WEB"
EOF
```

Then `docker compose -p results up -d --no-deps --force-recreate qa-ofelia` **before**
removing the container, `docker rm -f qa-db`, and only once the S3 archive of step 8 is
confirmed, `docker volume rm qa-db` and `docker exec qa-backup rm -rf /backup/queer-augsburg`.
`/root/qa-cutover` can go once turing's checkout is at the cutover commit or later, after
`git -C /mnt/alpha/manifest/server/public/queer-augsburg worktree remove /root/qa-cutover/after-window/src`;
with it goes P1's digest pin (`pre-postgres`), which only R1 used, and the tag
`:pre-postgres` can be removed. The server stays pinned by `QA_SERVER_IMAGE_TAG` as since day
step 3 ("Server image"), and `update-containers.sh` keeps refusing an untagged server.

`deployment/tests/cutover-after-window.sh` runs the three blocks against stand-ins for docker
and git: before O0 (plain web line), after the own login's day step 1 with each web line it
can have (O0's digest after its "Going back", a short-sha tag), at two- and four-space
indentation; refused between O0 and day step 1, for a commit without the own login after day
step 1, on a file changed since the compare, and on a staged compose file that would change
`qa-web`'s image, each with nothing copied.

## The own login

The server logs members in itself (`server/src/auth`): a link to the login email (10 minutes,
one use). Sessions are rows of `sessions` in `qa-pg`, named by the cookie
`__Host-qa_session`; a deploy logs nobody out. Interossea (`qa-interossea-web`,
`qa-interossea-server`) is stopped at the rollout and removed 30 days later ("After the
window").

The rollout and every way back are the scripts in `deployment/own-auth/`, one per step; this
section is their index and says what to read between them. Each script's header says what it
does, every STOP it can end on, and its success line.

**Where production starts from** (2026-11-16): the Postgres cutover is done. `qa-server` runs
the cutover commit's build, `firstdorsal/queer-augsburg-server:1f601785`, named by
`QA_SERVER_IMAGE_TAG` in `results/.env` ("Server image"); `qa-pg` holds the data, with
migration 1 alone (and the migrator's own table `migration_hashes`, which no migration
made); `qa-db` stays, connected to nothing, until the cutover's "After the window" (which runs
before O0 or after day step 1, never in between, and keeps `qa-web`'s live image line, see
there); `qa-web` runs the build of `48025df`, and O0 expects it under the plain image line the
template renders, `firstdorsal/queer-augsburg-web` (`:latest`), and stops on any other;
Interossea runs as before. So:

-   **O0 only once the owner has decided to stay on Postgres** (the cutover's day step 6
    checks passed). From day step 1 on, the cutover's R1 and R2 are no way back any more: R1
    puts the compose file and config from before the cutover back whole, over the own login's,
    and the Mongo server knows neither the login emails nor the sessions. The way back from
    the own login is its own "Going back", to the Postgres server that runs now.
-   **While the `mongo-source` feature still exists**: `import-login-emails`, which brings the
    login emails over from Interossea, is one of its binaries (O1 builds it from
    `server/Dockerfile.migrate`).
-   **Its migrations are every one after `0001`, `0002_own_auth.sql` first, until this
    rollout's "After the window"**: "Going back" parks the row of each, O1 takes a release
    whose migrations are an unbroken `0001`, `0002`, … (`deployment/tests/turing-blocks.sh`
    holds `server/migrations-sql/` to that rule), and `abandon` drops what they made. So a
    migration that comes inside the window only adds, since the server from before the own
    login must run on what it made once its row is parked, and it comes with its part of
    `abandon` (`deployment/tests/own-auth-sql.sh` fails while the schema after `abandon` is not
    the one of `0001` alone). No step names such a migration by its number. The cutover's
    "After the window" therefore leaves its `migration_hashes` migration, which drops a table,
    and the `mongo-source` feature to this rollout's "After the window" (see there).

The way back of both images is a reference the registry never moves, so nothing is tagged on
turing (no `:pre-own-auth`, unlike the cutover's `:pre-postgres`, which named an untagged
build), and every step checks the image ID it expects, not only the name. The server's way
back is its short-sha tag (`1f601785` today), which day step 1 notes in
`pre-own-auth/server-tag` together with the image ID `qa-server` runs (`server-image`); the
web's is its registry digest, which O0 reads off the running container and notes with its
image ID in `web-image` (`:latest` moves with every web build, and which `:<short sha>` the
running web is, is recorded nowhere). O1 notes the image IDs of the release it pulls in
`release-images`; day steps 4 and 6 start nothing when the release's tag names another build
by then, and "Going back" checks the old tag and digest against the noted IDs before it stops
anything. CI pushes a `:<short sha>` only from a push to `main` and never over a tag the registry
already has (`deployment/ci/registry-tag-free.sh`, in the jobs `docker-build-*` before the
push), so these checks only fail when something outside CI pushed.

**Login emails.** `users.email` is the login identity, `members.email` stays the contact
address. Nobody has a login email before the rollout: `import-login-emails` sets them once from
a dump of Interossea's `users`, by the rules below. It prints names and counts, never an id or an
address:

-   rule 1: the user has an Interossea account (same id) with a usable address: that one,
    verified. `login differs from contact email` counts those whose member data names another
    address; nothing to do, they log in as before.
-   rule 2: no Interossea account, but member data with a usable address (members the board
    entered): that one, unverified; the first link to it verifies it.
-   rule 3 `no source`, rule 4 (two users with one address, or an address another account
    already has) and rule 5 (`unusable email`): nothing. These users cannot log in until the
    owner sets their address (day step 8). Nothing is guessed. A link to the contact
    address of such a member makes no new account: the page says "Für diese Adresse gibt es ein
    Mitgliedskonto ohne Anmeldeadresse. Bitte wende dich an den Vorstand." (`account_needs_board`),
    and the same link works once the address is set.
-   `kept existing (differs)`: a user who already has another login email keeps it.
-   `users without login email … (with capabilities N, approved members M)`: who day step 8 is
    for.

`check` writes nothing; `import` writes in one transaction, reads back and ends with
`LOGIN EMAILS VERIFIED written=<n>`, or exits 1. A second `import` writes 0. Its tests are
`server/tests/login_emails.rs` (`--features mongo-source`). Addresses are compared as the
server compares them: `fold_login_email()` of migration 2 (trimmed, lower case, NFC). Every
recipe here uses it; `lower(btrim(…))` alone does not normalise, and the table's CHECK refuses
what it leaves.

**Capabilities** are set only by SQL ("Documents") or on the admin page; no login ever changes
them. The configuration has no list of admins: a `qa-server.yml` that still has
`auth.adminEmails` (any value) makes the server refuse to start.

**Exactly one `qa-server` process serves the API.** The rate limits, the mail budget, the key
that names a link's requester, the logouts pushed to open editors and the per-account limit of
member-data mails live in its memory and nowhere else: a second instance (scaled, or a
`docker run` of the server image against `qa-pg` to debug) gives every client and every account
a second allowance and a second mail budget, does not see the other's per-client link limits,
and leaves editors open after a logout the other answered, until their next session check.
One-off containers run only `change-login-email` (server image) and `import-login-emails`
(`qa-migrate`), never the server.

**Rate limits** count the client behind traefik, read from `X-Forwarded-For` only when the
peer is in `auth.trustedProxies`, rendered from `reverseProxy.trustedProxies` of turing's own
`config.yml`: `["192.168.160.27/32"]`, traefik's pinned address on `rp`. The tracked
`config.yml` has no such key on purpose: a config without it does not render, so a production
copy that lost its line fails instead of trusting every Docker bridge (`update-deployment.sh`
keeps turing's edits of that file and stops when they do not merge). The server refuses a
prefix broader than /24 (IPv4) or /64 (IPv6) unless `auth.allowBroadTrustedProxies` is true,
which the template renders only for `routing: local` (the local stack's proxy has an address
from Docker's pools, `deployment/local-config.sh`). A wrong list counts every request as
traefik's: the whole site would share one allowance. Beyond the clients, the whole server
has a budget of 30 link mails a minute and 200 an hour. Every link takes from the mail budget
while it lasts; past it a link to an address **without an account** still gets its 202 but no
mail, and the log says `auth: mail budget used up` (at most once a minute): somebody floods the login with made-up addresses, look at
the traefik access log. A link whose mail it held back is kept like a mailed one (it expires
unused), so the next request for the address meets the same cooldown either way and its
timing does not tell whether the address has an account. A link to an account's login address
takes from the budget like any other, so the budget ends up the same whoever was asked for
(anyone can watch it through a mailbox of their own), but it is never held back by it (a
stranger must not be able to lock every member out with it); the account notices do not touch
the budget. Both are bounded per account: links by the per-address caps (one link a minute and five
an hour per address and client, an IPv6 /48 counting as one client, twenty an hour per address),
notices by one mail per account and recipient every 10 minutes (changes in between go out together
in the next, from the server's minute timer). Two notices do not wait and take what waits along: the
account's first second factor, which needs a new login by link each time and so falls under the link
caps, and the block of its Authenticator-App's codes, at most once in 24 hours. Anyone can make
accounts, so their number bounds nothing; what is left is the per-client limits, e.g. up to 600 link
mails an hour from one IPv4 client into mailboxes it made accounts for. A budget of their own for
account mails would stop that, but a stranger who knows members' addresses could use it up and lock
them out; the owner keeps this trade-off.

Saving member data ("Meine Daten") sends a confirmation to the account's **login email**, never
to the contact address in the form, at most `auth.limits.memberMailsPerHour` (default 6) an
hour per account and per client; past that the data is saved without a mail, so a member who
saved often within the hour gets no further confirmation. The key
`auth.limits.loginCeremoniesPerMinute` is gone: a `qa-server.yml` that still has it stops the
start, with `unknown field` in the log before `Listening on`; the release before accepts it.

**Mail connections.** `mail.concurrentSends` (default 4) applies twice: the login's mails
(links, account notices) and all other mails (member data, the rest of the API) each have that
many SMTPS connections of their own to mailcow, so up to 8 at once by default; a flood of
member-data saves never keeps a link mail waiting.

**Backups off-host.** The privacy notice's deletion times are those of the live database. Every
copy outlives them. There are four kinds of copy, each with a bound of its own (the last two as
the operator's NixOS configuration has them on 2026-11-17: `modules/backup-array.nix`,
`docs/backup-array.md`):

-   **The volume `qa-backup`** on turing: the weekly `backup-qa-pg` dump
    (`queer-augsburg.pgdump`) and Interossea's weekly dump, each rewritten every week, and the
    rollout's own dumps (`/backup/own-auth` from O3 on, the dumps of day step 2,
    `pre-own-auth-…`, and of `server-update`, `pre-second-factor-…`), which stay
    until "After the window"; `abandon` removes `/backup/own-auth` earlier.
-   **The S3 archives**: `backup_script.py` uploads the whole volume as one encrypted archive
    per run (`[<time>]_QA-Backup.7z`, storage class `GLACIER_IR`) to the S3 bucket
    `AWS_S3_BUCKET_NAME`, where nothing deletes it but the bucket's lifecycle rule below.
-   **The operator's backup array**: encrypted drives at the operator's. A run by hand pulls
    turing's `/etc`, `/root`, `/mnt/alpha` and `/mnt/beta` onto them and keeps 12 read-only
    snapshots, **by count, not by age**: about six months when a run happens every two weeks,
    longer whenever runs are skipped. `/mnt/alpha` is Docker's data root, so every snapshot
    holds the volumes `qa-pg` (the files of the live database as they were that day),
    `qa-backup` and `qa-interossea-db`; `/root` holds `/root/qa-own-auth`.
-   **turing's mirror `/mnt/gamma`** (an encrypted disk in turing): a copy of `/mnt/alpha` and
    `/root`, written by turing's own `/root/backup.sh`, by hand, without a timer. It is as old
    as its last run; whether a run removes from the mirror what turing no longer has is in that
    script, not in this repository.

So a row the server deleted, an account deleted on request and a dump the cleanup removed are
still in every archive uploaded before, in up to 12 snapshots of the array, and in the mirror
at least until its next run.

The keys of the Authenticator-Apps (`totp_secrets.secret`, 20 bytes each) are stored as they
are, not encrypted with a key of their own. A copy holds them once it was made after a key
existed, that is after the second factor's release ran and a member set an app up:

| Copy | Holds the keys | Encrypted |
| ---- | -------------- | --------- |
| The live database (volume `qa-pg`) | yes | no (turing's LUKS disk `/mnt/alpha`, unlocked while turing runs) |
| `queer-augsburg.pgdump` in `qa-backup` (weekly) | yes, from its first run after `server-update` | no (the same disk) |
| The dump of `server-update` in `qa-backup` | the first one no (taken before the migration); one after `server-back`, or of a fix release, yes | no (the same disk) |
| The dump of a day step 2 after "Going back" from the second factor's release | yes (the table stays after "Going back") | no (the same disk) |
| The S3 archives | yes, each uploaded after `server-update` | yes (`backup_script.py` encrypts the archive) |
| The operator's backup array | yes, in every snapshot of `/mnt/alpha` taken after `server-update` | yes (encrypted drives) |
| turing's mirror `/mnt/gamma` | yes, from its first run after `server-update` | yes (LUKS) |

None of the steps prints a key, and qa-pg logs neither a failing row nor the parameters of a
statement (`server-update` and day step 2 refuse until `log_error_verbosity` is `terse`). A dump
that holds them is restored outside production only after `DELETE FROM totp_secrets` in the
copy. A failed dump of the steps is removed again, so no unlisted dump stays in `qa-backup`.

**The retention period is the owner's decision and is not set yet** (owner, 2026-11-28: the
backups are settled after the rollout, as a topic of their own). Until it is set, the archives
are kept for good, and the privacy notice promises no deletion of backups: it says that the
copies keep deleted data and have no fixed period ("eine feste Löschfrist gibt es für sie
derzeit nicht", held by `web/src/pages/Impressum.test.ts`). Once there is a period,
`<RETENTION_MONTHS>` months, the notice names it for every copy, and only the archives have a
rule that enforces it: the array's bound is a number of runs, and nothing in this repository
bounds the mirror. So the period is at least the longest time any of the four keeps a copy, or
the array's and the mirror's retention are changed to fit first. The rule for the archives,
with an account that may change the bucket's lifecycle (not qa-backup's), from your own
machine. S3 counts days from the upload and rounds the expiry up to the next midnight UTC, so
`<RETENTION_DAYS>` is
30 × <RETENTION_MONTHS> − 3, which ends within <RETENTION_MONTHS> calendar months whichever
month the upload falls in; the removal itself runs asynchronously after that. The rule covers
every key that starts with `[`, which is how the archives are named, and nothing else in the
bucket:

```sh
aws s3api put-bucket-lifecycle-configuration --bucket <bucket> --lifecycle-configuration '{"Rules": [{"ID": "qa-backup-archives", "Status": "Enabled", "Filter": {"Prefix": "["}, "Expiration": {"Days": <RETENTION_DAYS>}, "NoncurrentVersionExpiration": {"NoncurrentDays": 1}, "AbortIncompleteMultipartUpload": {"DaysAfterInitiation": 1}}]}'
aws s3api get-bucket-lifecycle-configuration --bucket <bucket>
```

`GLACIER_IR` bills at least 90 days per object, so a period under three months saves nothing.
`NoncurrentVersionExpiration` matters only if the bucket keeps versions: there an expiry only
hides the archive behind a delete marker, and the old version goes a day later. The archives
uploaded before the rule are covered too (S3 applies it by age). Once the rule is in place and
the array and the mirror keep nothing longer, the privacy notice can name the period ("alle
Sicherungskopien werden spätestens nach <RETENTION_MONTHS> Monaten gelöscht");
`deployment/tests/turing-blocks.sh` checks the command's JSON.

**Local development**: `server/dev/config.example.yml` runs a server with `dev.enabled`, which
adds `POST /api/auth/dev_login/` (a session for any address, no mail) and prints the login
mails with their links (`dev.logMail`). The template never renders `dev.enabled`.
`deployment/tests/templates.sh` checks the templates of this section (its rendered part with
mows-cli: `MPM=mows bash deployment/tests/templates.sh --render`).

### How the steps run

Every step runs from a checkout of the release commit (before the merge: of the branch) on
your own machine:

```sh
bash deployment/own-auth/on-turing.sh <step> [argument…]
```

`on-turing.sh` sends `ssh root@turing 'bash -s'` the arguments (quoted for bash, so fish never reads
them), `deployment/own-auth/lib.sh` and the step on standard input; root's login shell is fish, and
nothing is copied to turing. With `--print` before the step it writes that stream to stdout instead
(the tests feed it to `bash -s` against stand-ins). A step run as a file of its own refuses. Each
step stops at its first failing command and **ends with its success line in capitals** (`WEB PINNED
…`, `OLD SERVER LISTENING`, …): output that does not end with it did not finish, whatever the exit
code says. A `STOP: …` line says why it stopped and whether anything changed. On turing everything
happens in `/root/qa-own-auth` (mode 700, `$W` in the scripts): the checkout of the release commit
(`src`, its short sha in `sha`), the files rendered from it (`staged`), the image IDs (`web-image`,
`release-images`), the state to go back to (`pre-own-auth`, and `pre-second-factor` once
`server-update` ran), the releases set aside (`release-<sha>-<UTC time>`), the dumps of day step 2
and `server-update` (`dumps`, `dumps-uploaded`) and the reports.

### Before the day

**The order is fixed: O0, then the merge, then O1 to O4.** Day step 4 runs the CI image of the
release commit, which CI builds only from a push to `main`, so the release is merged before the
day. From the merge on, `firstdorsal/queer-augsburg-web:latest` is the bundle of the own login,
which fails every login against a server without `/api/auth/*`; the server is safe behind
`QA_SERVER_IMAGE_TAG`, the web is not. So O0 pins the running web first, and from the merge
until day step 6 `qa-web` is not pulled or recreated by hand.

-   **O0.** `bash deployment/own-auth/on-turing.sh o0-pin-web` → `WEB PINNED <digest>`. Pins
    `qa-web` to the build running now by its registry digest: pullable, so
    `update-containers.sh` keeps working, and fixed, so a pull and `up` keep the old bundle.
    Only the web's image line of the live compose file changes; nothing is recreated. Stops on
    a second run, on a pin without its record (an earlier O0 that stopped halfway: the STOP
    names the copy to restore), and when the compose file has not exactly one plain web line.
-   **The merge.** Before it, on your own machine with mows-cli (it cannot run in CI):
    `MPM=mows bash deployment/tests/templates.sh --render`, `MPM=mows bash
    deployment/tests/own-auth-drill.sh` and `MPM=mows bash deployment/tests/cutover-after-window.sh`
    pass (the templates rendered as production renders them, and the steps on that compose
    file); CI runs the rest of every test. Also before it:
    -   The privacy notice has none of the owner's placeholders left: `grep -F -e
        '<MAIL_OPERATOR>' -e '<RETENTION_MONTHS>' web/src/pages/Impressum.tsx` prints nothing
        (O1 stops on a release that still has one). It names the mail server's operator and
        promises no period for the backups ("Backups off-host": the period is open with the
        owner, and a notice that names one waits for the lifecycle rule, the array and the
        mirror to keep to it).
    -   The rehearsal on the dev domain has passed, on a build of the tree that is merged (not
        of an earlier state of the branch): real mail; the link and then the passkey button,
        with a phone and with a security key, in Safari, Firefox and Chrome; the items "Server
        updates until After the window" lists for the second factor (a code, five wrong codes,
        no factor, no key dialog, the old bundle); an installed PWA across the change of image,
        "Going back" against the migrated database, and the import on an anonymized dump. The owner
        notes the result with the commit it ran on; until then this stays open, whatever ran before
        (a desktop browser with a virtual authenticator proves none of the devices).

    Then merge the release commit to `main` and wait until its image jobs are green. The release
    commit (`<short sha>` below) is a commit on `main` whose `docker-build-server` **and**
    `docker-build-web` jobs both ran green: CI builds both images, after the tests, only for the
    last commit of a push to `main`, so a commit pushed together with later ones has no tag, and
    neither has one whose tests failed. O1 pulls both and stops on a missing one, days before the
    downtime instead of in it.
-   **O1.** First, in turing's own `deployment/config.yml`, under `reverseProxy:`, the line
    `    trustedProxies: ["192.168.160.27/32"]`. Then
    `bash deployment/own-auth/on-turing.sh o1-checkout <short sha>` → `RELEASE <sha> PULLED,
    CHECKED OUT, RENDERED AND BUILT`: both release images pulled and their IDs noted (the day
    downloads nothing), a checkout of the release commit (its first 8 characters, as CI tags
    the images), its files rendered with production's `config.yml`, and the image with the
    import tool (`qa-migrate:<sha>`). Stops, with nothing checked out: on an argument that is no
    short sha, before O0, while a release is checked out, without the trusted proxy line, on a
    release whose `web/src/pages/Impressum.tsx` git cannot read or that still has
    `<MAIL_OPERATOR>` or `<RETENTION_MONTHS>`, on a release image CI never pushed or one
    without an image ID, on migrations that are not an unbroken `0001`, `0002`, … (a gap, fewer
    than these two, or a file that is no `<four digits>_<name>.sql`), on a parked file that is
    not the row of its version (one line of six fields, the version in the file's name,
    `success` `t`, a checksum of 96 hex digits), and on a migration file that git cannot read
    or that is not byte for byte the one whose row "Going back" parked (the file's checksum is
    in that row). A parked row of a version the release does not have is no reason to stop: O1
    says that it stays parked. When something fails after the checkout (the checkout is not at
    the commit, the render, a staged compose file that does not name the web's image once, the
    build of the import image), it removes the checkout and `staged` again, or names the
    command that does when it cannot: O1 once more after the cause is fixed. Only an O1 cut
    off before it could clean up leaves them; the next O1 then names the two commands that
    remove them.
-   **O2.** `bash deployment/own-auth/on-turing.sh o2-compare` → `COMPARED: read every diff
    above (<n> of 4 differ)`. Prints every diff of the rendered files against production and
    notes a checksum of the six files day step 1 replaces and copies; day step 1 refuses to run
    when one of them changed since (then O2 again). The expected differences, and nothing else:
    `qa-server.yml` gains a comment above `dev:` (the keys of the Interossea login) and the
    `auth:` block (`trustedProxies` with traefik's address, `allowBroadTrustedProxies: false`,
    `interosseaLegacyRoutes: true`, and their comments), and `allowedOrigins` loses
    `http://localhost:5173`; `qa-web.yml`'s `permissions-policy` has
    `publickey-credentials-create=(self), publickey-credentials-get=(self)` instead of
    `publickey-credentials-get=()`, and `style-src` is `'self'` alone if the live copy still has
    the two `sha256-…` hashes (the cutover rendered it from `1f60178`; `824cc4e` dropped them
    from the template, and the bundle of `48025df`, the web that runs, needs neither, so the old
    web of "Going back" runs with the new copy too); the compose file gains the routers
    `qa-accounts-redirect` (on `qa-web`, with its middleware) and `qa-accounts-server-legacy`
    (on `qa-server`), both `priority: 1`, and names `qa-web` without O0's digest.
    `email-templates/`: none. `data/`: only the backup job's own state,
    `data/backup/app_data/backup.log` and `last_backup` (it writes both at every run; the
    render has an empty log and the seed `1000000000`), which no step copies; so the success
    line says `3 of 4 differ`. Anything else was edited on turing by hand:
    understand it before going on. (`templates.sh --render` holds this list against the two
    trees rendered: "Tests".)
-   **O3.** `bash deployment/own-auth/on-turing.sh o3-dry-run` → `DRY RUN DONE: read <W>/check.txt`.
    A dry run of the import on production, days before: Interossea dumped into the backup
    volume, `import-login-emails check` against the live database with the number of
    Interossea users counted on the live Interossea database, never in the dump, so a wrong or
    empty dump cannot pass. `check` works before migration 2 (the server from before the
    rollout has no `users.email`, so nobody counts as having one). The owner reads the counts
    and prepares day step 8 for the users who matter.
-   **O4.** Only once the rehearsal on the dev domain has passed on the release's tree (a
    precondition of the merge above): tell the members that everybody logs in once more, by a
    link to the address they always used, and that editors close open documents at the
    announced time.

### The day

1.  `bash deployment/own-auth/on-turing.sh day1-way-back-and-files` → `WAY BACK KEPT, NEW
    FILES IN PLACE`. Notes the server's tag and the image ID `qa-server` runs, keeps the three
    files the release changes in `pre-own-auth/` and copies the staged ones over them. Stops,
    with nothing changed, on an earlier run's `pre-own-auth`, a `QA_SERVER_IMAGE_TAG` that is
    no short sha, a `qa-server` that does not run the build its tag names, and a file changed
    since O2.
2.  `bash deployment/own-auth/on-turing.sh day2-dump` → `API DOWN, DUMP <name> CHECKED`. The
    API goes down (nothing writes now), the database is dumped and the dump restored and
    compared by `pg-restore-check.sh`. The dump is the state from before migration 2 and the
    import, the one way to undo what they did to `users` if that shows only days later: so it
    has a name of its own, `pre-own-auth-<UTC date>-<time>-<nanoseconds>.pgdump`, which the
    weekly `backup-qa-pg` job (it rewrites `queer-augsburg.pgdump`) never touches, is never
    written over (a taken name stops the step), is listed in `$W/dumps` once its check passed,
    and goes to S3 in day step 9. Every attempt takes one ("Forward again" starts here too),
    since members wrote in between. A dump that fails or fails its check is removed again.
    Stops with the API left running after an abandon, when day step 1 kept no way back
    (`pre-own-auth`), when `QA_SERVER_IMAGE_TAG` is not the tag day step 1 noted (the new
    server runs then, and a new attempt starts with "Going back"), and while qa-pg does not
    log tersely (the import of step 3 brings every migration of the release; "Server updates
    until After the window" says how it is set).
3.  `bash deployment/own-auth/on-turing.sh day3-import` → `LOGIN EMAILS IMPORTED`. The login
    emails, from a fresh dump of Interossea (it still runs, but nobody can reach the app),
    imported twice: the second run must write nothing. The import first applies every migration
    of the release that the database lacks (migration 2 with the new tables and columns, and
    those after it); the server of step 4 finds them applied. Without day step 1's
    way back, or on another tag than the one it noted, it stops with nothing changed (the
    import belongs between day steps 2 and 4). Anything else but its success line → "Going
    back". When it stops before the import wrote (a count that does not match, an unreadable
    dump, a failed `mongodump`), the import applied no migration: "Going back" steps 1 and 2
    still apply as written (day step 2 stopped the API, and step 1 parks what
    `_sqlx_migrations` has, on a first attempt nothing, and starts the old server), step 3
    does not (no new server ran).
4.  `bash deployment/own-auth/on-turing.sh day4-server` → `NEW SERVER LISTENING <image ID>`.
    The new server, the build O1 pulled: `QA_SERVER_IMAGE_TAG` set to the release's short sha
    (not without a release checked out, O1's record of its images or day step 1's way back,
    not after an abandon, not while `QA_SERVER_IMAGE_TAG` is another tag than day step 1 noted,
    after `server-back` for one, whose way forward is `server-update`, nor with a checkout whose
    migrations are not an unbroken `0001`, `0002`, …: a STOP with nothing changed), pulled, and
    started only while the tag still names the image ID O1 noted. Then the checks of "After a
    server update", made by the step: `qa-server` runs that image and logs
    `Listening on` within 60 s; its start line about the trusted proxies is exactly
    `auth: trusted proxies: 192.168.160.27/32 (X-Forwarded-For is read from these peers only)`,
    it logs exactly `auth: Interossea legacy routes ON (auth.interosseaLegacyRoutes), until the
    cleanup release` (without the routes, a cached bundle from before the own login gets a 404
    and renews without pause, forever, from every open tab) and nothing mentions a dev login;
    `_sqlx_migrations` can be read and lists exactly the release's migrations, each with
    `success = t`; `pg-owner-check.sql` passes. A STOP after the start leaves the new server
    running: "Going back" (another trusted proxy: fix the line in turing's `config.yml` first).
5.  `bash deployment/own-auth/on-turing.sh day5-stop-interossea` → `INTEROSSEA STOPPED`.
    Interossea stops; its database keeps running (no writer is left, its weekly dump job stays
    green, and it is the state to go back to). Both have `restart: always`, with which Docker
    starts a stopped container again when the daemon starts (every reboot of turing), so their
    restart policy goes too. **Until "After the window", `up` only with service names.** A
    plain `docker compose -p results up -d` creates and starts every service of the file,
    Interossea with its `restart: always` included: its routers then outrank the priority-1
    ones, and `accounts.queer-augsburg.de` shows the old login and sends its mails again.
6.  `bash deployment/own-auth/on-turing.sh day6-web` → `NEW WEB RUNNING <image>`. The new web:
    the build of the release commit itself, by its tag (`:<short sha>`, which CI pushes with
    `:latest`), not `:latest`, which may already be a later web commit merged since O1. It
    pulls the tag first and goes on only while it still names the image ID O1 noted; then it
    replaces whichever web line the compose file has (the staged one's plain name, or O0's
    digest after "Forward again"), recreates `qa-web` (the header is cached with the document)
    and asks the site for up to 30 s for the passkey `permissions-policy` (traefik routes the
    new container only about 2 s after `up`). Every STOP ends with `"Going back"`: the new
    server runs, and the old web cannot log anyone in. On a tag that cannot be pulled or was
    pushed again the compose file and `qa-web` are unchanged; after a later STOP `qa-web` may
    run the new web already, and "Going back" step 2 pins O0's digest again. `qa-web` stays on that tag until the release of "After the window" renders the
    compose file anew (the cutover's "After the window" carries the live line over); until then
    a web update goes out by "Web updates until After the window" below, never by a pull.
7.  Smoke test, by the owner at a browser; everything must pass, else "Going back":
    -   `https://api.queer-augsburg.de/api/meetings_overview/` and `/api/ical_feed/` → 200.
    -   `curl -s -X POST https://api.queer-augsburg.de/api/auth/magic_link_request/ -H 'content-type: application/json' -d '{"email":"x@example.org"}'`
        (no `Origin`) → 403 `origin_rejected`.
    -   Log in by mail as a capability holder: the mail comes from `no-reply@queer-augsburg.de`,
        the page asks "Als … anmelden", `/ich` shows the old member data, "Admin" is in the
        navigation.
    -   Add a passkey on a phone, then one on a desktop. Log out and log in by link: the page
        asks for the passkey ("Passkey verwenden"); add the Authenticator-App under "Ich" and
        log in by link with a code from it. The first passkey gives a mail "Neuer Passkey
        für dein Konto …" at once; an account gets at most one notice mail every 10 minutes,
        so further changes within them come together up to about 11 minutes later (the
        server's minute timer), one change as "Neuer Passkey …" or "Passkey … entfernt",
        several as "Passkeys deines Kontos bei Queer Augsburg geändert" naming each. A second
        mail that comes only then is no failure. Not held back: the account's first second
        factor (the first passkey, or the first Authenticator-App) and the block of its codes
        after too many wrong ones, which take what waits along.
    -   Open a document in one browser, "Überall abmelden" in another: the editor says
        "Bitte melde dich neu an" within a second.
    -   A browser still on the old bundle shows "logged out", and its "Login" lands on
        `/login`. Its service worker answers that navigation itself until the new one has
        installed its precache (about 2.2 MB): an empty page under the header there is the old
        bundle, and a reload shows the login page. Members who report a blank login page on the
        rollout day get the same answer: reload once.
        `curl -s -o /dev/null -w '%{http_code} %{redirect_url}\n' https://accounts.queer-augsburg.de/x`
        prints `302 https://queer-augsburg.de/login` (a GET: traefik answers the HEAD of
        `curl -I` with 307).
    -   Rate limit by the real client, from one machine, to your own address (the cooldown keeps
        it to one mail):
        `for i in $(seq 11); do curl -s -o /dev/null -w '%{http_code}\n' -X POST https://api.queer-augsburg.de/api/auth/magic_link_request/ -H 'Origin: https://queer-augsburg.de' -H 'content-type: application/json' -d '{"email":"<owner address>"}'; done`
        prints ten `202` and one `429`. Right after, the same request once from another network
        (a laptop on a phone's hotspot): `202`. A `429` there too means `trustedProxies` is
        wrong and every request counts as traefik's.
8.  Users who matter (capabilities, approved members) and have no login email:
    `bash deployment/own-auth/on-turing.sh login-support without-login-email` lists them (id,
    name, contact address, capabilities; to your terminal only). The owner sets each address
    after checking with the person, by "Login support" → `change-login-email <user id>
    <address>`. "another account has this login email" means the person logged in with that
    address since and got a new, empty account (a member whose contact address it is gets
    `account_needs_board` instead, so this happens only for an address no member record has).
    Joining two accounts is the board's decision, done by hand (member row, capabilities), never
    by a tool.
9.  `bash deployment/own-auth/on-turing.sh day9-upload` → `DUMPS UPLOADED: <names>`. After
    the downtime: the dumps of day step 2 (and of `server-update`, which names it as its next
    step) to S3 now, not with the next weekly upload. Uploads the whole backup volume as the
    weekly job does (`send_backup` of `backup/src/backup_script.py`) and leaves its schedule
    alone. Every dump `$W/dumps` lists must be in the volume first, and only an upload that
    exited 0 records them in `$W/dumps-uploaded`. Exit 0 is an upload; check in the bucket that
    the archive holds the newest `pre-own-auth-….pgdump` or `pre-second-factor-….pgdump`.

### Web updates until After the window

From day step 6 until the release of "After the window", `qa-web` runs the tag day step 6 set
(and from O0 to day step 6 O0's digest): `update-containers.sh`, or `pull qa-web` and `up -d
qa-web`, fetch that same image again and deploy nothing, without a word. A web fix goes out by
its own commit's short sha (its `docker-build-web` job green), the same way as day step 6:
`bash deployment/own-auth/on-turing.sh web-update <short sha>` → `NEW WEB RUNNING <image>
(BEFORE: <image>)`. It pulls the image before it touches the compose file, so a sha CI pushed
no web tag for stops with nothing changed, and it checks that `qa-web` runs the image it pulled.
The tag in `BEFORE:` is the way back: the same step with that sha. It refuses while `qa-web` is
not on a short-sha tag: between the merge of the release and day step 6, and after "Going back"
step 2, there is no web update, since every web build of `main` has the new login.

### Server updates until After the window

From day step 4 until "After the window", `$W/sha` names the release that runs, and a release
with a migration cannot go back by its tag ("Server image"): the server from before it refuses
the database. The release of the second factor is such a release and goes out by
`server-update`, and so does every fix release after it; `server-back` is the way back to the
build from before the second factor.

**Before the release**, as before every merge of the own login: on your own machine, on the
tree that is merged, `MPM=mows bash deployment/tests/templates.sh --render`, `MPM=mows bash
deployment/tests/own-auth-drill.sh` and `MPM=mows bash deployment/tests/cutover-after-window.sh`
pass (CI runs the rest). The rehearsal on the dev domain has passed on a build of that tree, and
the owner notes the result with the commit it ran on: the link and then "Passkey verwenden",
with a phone and with a security key, in Safari, Firefox and Chrome; the link and then a code of
an Authenticator-App; five wrong codes on one link (the link is void, "Neuen Link anfordern");
an account without a second factor (the link alone logs in); a browser that shows no dialog for
the key (the hint after 15 s and the way out); a tab on the web bundle from before the release
(below). The release commit has both images: its `docker-build-server` and `docker-build-web`
jobs ran green (a fix release too: `server-update` pulls both tags of one sha, and CI builds
them only for the last commit of a push to `main`).

Which steps belong where, by what `qa-server` runs:

| State | `qa-server` runs | The steps that belong |
| ----- | ---------------- | --------------------- |
| After "Going back" (Interossea is the login) | the tag of `pre-own-auth/server-tag` (`1f601785`) | "Forward again", "Forward with a new release commit" (`new-release-set-aside`, O1, O2, `new-release-files`), day steps 2 to 9, `abandon`, login support but removing second factors |
| The own login (since 2026-11-30) | the release `$W/sha` names (`3fff8c39`) | "Going back", `web-update`, `day9-upload`, login support but removing second factors, `server-update` |
| The second factor, or a fix after it | the release `server-update` set; `pre-second-factor/` records `3fff8c39` | `server-update` (a fix release, straight on), `server-back`, "Going back", `web-update`, `day9-upload`, all of login support |
| Between the swap and the start of a release (a STOP of `server-update`: the second factor's or a fix) | the build that ran before the swap: the release set aside, which `$W/previous` names, or, at the first `server-update` and after `server-back`, the build `pre-second-factor/` records (`$W/previous` then names the release set aside, not what runs); `$W/sha` names the new one | `server-update` of the new one, `server-back` |
| After `server-back` | `3fff8c39`, with the second factor's release still checked out | `server-update` (the same release again, or a fixed one), `server-back` again, "Going back", `web-update`, `day9-upload`, login support but removing second factors |
| The release of "After the window" runs (a migration beyond the release checked out) | that release | all of login support, `after-window-cleanup`, `web-update`, `day9-upload`; no way back any more (`back1-old-server` refuses) |
| After `after-window-cleanup` (`/root/qa-own-auth.window-closed`) | any later release | all of login support |

`server-update`, `server-back`, day steps 2 to 4, "Forward again", O1, `new-release-set-aside`,
`abandon`, `web-update` (off a short-sha tag), login support and `after-window-cleanup` refuse,
with nothing changed, where they do not belong; `back1-old-server` refuses only after the release
of "After the window". "Going back" step 2, day steps 5 and 6 and `day9-upload` do not ask: place
them by this table. `after-restore` follows every restore in every state until the cleanup ("A
restore inside the window").

The record in `pre-second-factor/` is the way back to the build from before the second factor,
written by the first `server-update` and never written over. A fix release goes straight from
the second factor's release (no member gets the passkey-alone login back for a fix): the record
stays (its tag and image must differ from the running ones, and the migrations applied must be
more than the record's; otherwise it is the record of another attempt, which the STOP says to
move away), and `server-back` from any later release parks every migration the recorded build
does not have.

**The owner tells all members** before the release (the count of accounts with passkeys below
is how many it concerns at once): "At the release you are logged out once. Log in again with
the link from the mail. If you have set up a passkey, the page then asks for it." Whoever logs
in with a security key sets the Authenticator-App up at that first login as a second way: some
browsers, Brave on Android among them, show no dialog for a key, and only the board can remove a
factor. The count, before the release and right after it (the release removes no passkey, so
both are the same):

```sh
ssh root@turing 'bash -s' <<'EOF'
docker exec qa-pg psql -X -U qa_owner -d queer-augsburg -At -c "SELECT count(DISTINCT user_id) FROM webauthn_credentials"
EOF
```

After a `server-back` to the build without the second factor, one sentence to all members:
"Until further notice the passkey works without the link again, and the Authenticator-App is not
asked for."

Once, before the first step that can bring the second factor's migration (`server-update`, or
day step 2 of an attempt), `qa-pg` must log failing statements tersely: `docker exec qa-pg psql
-X -U qa_owner -d queer-augsburg -c 'ALTER SYSTEM SET log_error_verbosity = terse' -c 'SELECT
pg_reload_conf()'` (it stays in the volume's `postgresql.auto.conf`). At the default a CHECK or
NOT NULL violation on `totp_secrets` logs `Failing row contains (…)` with the 20-byte key whole,
and a logged statement its parameters. Both steps refuse until `SHOW log_error_verbosity` is
`terse` for `qa_app` (the role the server connects as), while any role or the database has a
setting of that name of its own (`pg_db_role_setting`, even a terse one; the STOP names role and
database), and while the configuration files hold another value than `terse` that a reload has
not applied yet.

**The release**: `server-update`, at once `web-update`, then `day9-upload`.

-   `bash deployment/own-auth/on-turing.sh server-update <short sha>` → `SERVER UPDATED TO <sha>
    (<image ID>): web-update <sha> AND day9-upload NEXT`. With nothing changed it refuses after an
    abandon; while `qa-server` runs none of: the release `$W/sha` names, the build
    `pre-second-factor` records, the release `$W/previous` names (with the release asked for checked
    out); on a record that does not fit what runs (after `server-back`, a version whose row a
    stopped run put back from its parked file counts as the record's); while qa-pg does not log
    tersely (the STOP says how it is set); on an image that cannot be pulled; on the checkout or
    rendered files of a cut-off run; on migrations that do not fit (as O1, and every applied
    migration must be the release's file byte for byte, as the server checks it at its start); on a
    parked row of another database; and on changes of its own in the old release's worktree (git
    would refuse to remove it). It checks the release out next to the one that runs (`$W/src.new`),
    renders it with production's `config.yml` (`$W/staged.new`) and compares it with `results/` as
    O2 does: the compose file (the web's image line apart), `config/`, `email-templates/` and
    `data/` (the backup job's own state apart) must be the same, since this step changes no rendered
    file; one that does goes "Going back" and "Forward with a new release commit". It builds the
    import image and takes a dump, `pre-second-factor-<UTC date>-<time>-<ns>.pgdump`, checked by
    that release's `pg-restore-check.sh --live-may-differ` while the old server runs on, listed in
    `$W/dumps` only after its check passed and removed again from `/backup` when `pg_dump` or the
    check fails. A failure up to here removes the checkout and the rendered files again (or names
    the commands for what it could not remove) and says that the import image stays. Then the
    record's missing files (`server-tag`, `server-image`, `migrations`: tag, image ID and the
    versions with `success = t` of the build that runs, each through `.new`; a failure names the
    dump that is listed and the record files there are; so does a failed write of `previous.new`,
    `release-images.new` or `sha.new`), `$W/previous` (the sha and image ID of the release it sets
    aside, and the directory it sets it aside into: a line `aside <directory>`), the old release's
    records into `$W/release-<old sha>-<UTC time>` (its import image stays until "After the window")
    and the new one in its place; a STOP in between names the commands still needed, the moves into
    the directory set aside too. Then the image is pulled again and must still be the one recorded,
    and only then the parked row of every version of the release that `_sqlx_migrations` lacks goes
    back (after `server-back`, its checksum and its database compared first); the tag is set and
    `qa-server` starts. The new server applies the rest of its migrations at its start; then the
    checks of day step 4 (`Listening on`, the start lines, exactly the release's migrations with
    `success = t`, `pg-owner-check.sql`), and `$W/previous` goes. It prints how many accounts have a
    second factor and how many of their live sessions proved none (from now on no login), which web
    runs, and the dump `day9-upload` uploads; counts that cannot be read end with a STOP that says
    the update is done. **The way out of each STOP**: up to the dump nothing was changed (a failed
    dump is removed again); in the swap, run the commands the STOP names, then `server-update <sha>`
    again; while the image is pulled again or a row goes back (the old server runs on: the release
    `$W/previous` names, or the recorded build), `server-update <sha>` again, which takes the
    checkout it has, or `server-back`; once the tag is set, `server-back`. The same release once
    more (after `server-back`) takes its dump before it puts a row back.
-   `bash deployment/own-auth/on-turing.sh server-back` → `OLD SERVER <tag> LISTENING: NO SECOND
    FACTOR IS ASKED FOR, TELL THE MEMBERS` (or `OLD SERVER <tag> LISTENING` alone, when the
    recorded build has the second factor's migration, or that migration never ran here: a stop
    of the first `server-update` before its start). Back to the build `server-update`
    recorded, from the second factor's release, any fix after it, or a stop of `server-update`
    between its swap and the start. With nothing changed it refuses without that record, after
    an abandon, while `qa-server` runs none of the release `$W/sha` names, the recorded tag and
    the release `$W/previous` names (after "Going back" the way forward is "Forward again"),
    when docker cannot say which image runs, while no release is checked out in `$W/src` (a
    stop in the swap of `server-update`: run its commands first), when the recorded tag names
    another image ID than recorded (the STOP says how to tag it again), when a row cannot be
    copied and checked, and when the database's OID cannot be read. While the new server still
    runs it copies and checks the row of every migration the recorded build lacks, as "Going
    back" step 1 does, and reads the database's OID; then `qa-server` stops, and in one
    transaction those rows are parked (`$W/sqlx-<version>.row`, with the database's OID in
    `sqlx-<version>.database`, also over an older one) and, when the recorded build lacks the
    migration that adds the four new kinds of notices and that migration ran here (its row is
    parked now or was before), every such notice that was not mailed, a claimed one too, is
    deleted: that build cannot read them, and its mails would fail every minute for that
    account. It prints `security notice not mailed, deleted: user <user id>, <kind>` for each
    (no address), `security notices not mailed, deleted: <kind> <n>, …` and `tell the owner:
    <n> security notices were not mailed`; the owner can tell each member what they did not
    hear. Nothing else goes: sessions, passkeys and Authenticator-Apps stay, and when the second
    factor's release runs again it judges every session again (a session that proved none on an
    account with a factor is no login). Then the recorded tag, and `qa-server` must run the
    recorded image and log `Listening on`; `$W/previous` goes. A second run parks nothing more.
    **The way out of each STOP** after `qa-server` stopped: the transaction failed (nothing
    parked or deleted): `server-back` again, or start the release again with `docker compose -p
    results up -d --no-deps qa-server`; another image: `docker tag <recorded image ID>
    ghcr.io/firstdorsal/queer-augsburg-server:<tag>`, then `server-back` again; no `Listening on`:
    `docker logs qa-server`, then `server-update <the release's sha>` brings the release back
    and puts its parked rows back. Each STOP that names its way out is the last line. **While
    the recorded build runs, no second factor is asked for and a passkey logs in by itself
    again: the owner tells the members.** A passkey added since the release (registered
    without asking for a discoverable credential) may be offered only after the member typed
    the address on the login page; the owner says that too. The web stays (the new web reads
    the old server's answers and shows no Authenticator-App); `web-update <old sha>` brings the
    old page. Day step 4 refuses then (`QA_SERVER_IMAGE_TAG` is not the tag day step 1 noted):
    the way forward is `server-update`.
-   Drilled on 2026-12-05 against the images built from `git archive 3fff8c39` and from the
    working tree of 2026-12-05 over `d37a605` (the second factor's release before its merge),
    on Postgres 18.6 set up as `qa-pg` (`pg-init.sql`, the servers as `qa_app`): `3fff8c39`
    made 0001 and 0002; `server-update` checked the dump, and the new server applied 0003 and
    passed the checks of day step 4; `server-back` parked row 3, deleted the unmailed notice and
    started `3fff8c39`, which mailed an account's waiting passkey notice and took the new
    release's sessions as logins; `server-update` of the same release put row 3 back and the new
    server started on it. `3fff8c39` refuses the database with row 3 (`migration 3 was
    previously applied but is missing in the resolved migrations`), and a notice of a new kind
    left unmailed makes its mails for that account fail every minute (`invalid value
    "TotpAdded" for enum NoticeKind`). Since that run `server/` changed in a test of
    `server/src/auth/mod.rs` (`#[cfg(test)]`, in no image) and in the options of a passkey
    registration (`residentKey: "discouraged"`, `server/src/auth/webauthn.rs`): no migration,
    nothing stored, and no drill step registers a passkey.
-   After the release, smoke test at a browser: log in by link with a passkey ("Passkey
    verwenden"), and with a code of an Authenticator-App; five wrong codes on one link void it
    ("Neuen Link anfordern"); an account without a second factor logs in by the link alone; a
    browser that shows no dialog for the key shows the hint after 15 s and the way out; a tab
    still on the old bundle (below).

**A web bundle from before the release** against the new server (until `web-update`, and in
tabs that stay open): a fresh page load makes one `passkey_login_start`, gets 400
`invalid_request` and stops silently; one more such call follows each failed link request, each
"Andere Adresse verwenden" and each failed passkey click. No loop; the form and the link login
work, except for an account with a second factor: its link page shows the server's text of
`second_factor_required` ("… lade die Seite neu und öffne den Link aus der E-Mail noch
einmal") with "Erneut versuchen", which is refused again, until the new page is loaded. Only a
tab that was open across the release, with an autofill request waiting, retries, every 60 s
while the tab is visible. "Mit Passkey anmelden" there shows the server's text "Die Anfrage
passt nicht zu dieser Version der Seite. Bitte lade die Seite neu …", and the button is usable
again. The old bundle checks for a new service worker only on a plain 404, so the reload that
text asks for brings the new page only once the browser's own update of the service worker is
in. Its banner still tells members in the iPhone home-screen app to log in with a passkey.

### A restore inside the window

Until `after-window-cleanup` leaves `/root/qa-own-auth.window-closed`, a dump goes back into a
fresh database, and `after-restore` makes `_sqlx_migrations` and the parked rows fit the build
`QA_SERVER_IMAGE_TAG` names (a restore of the dump alone would let a server apply a migration
again over what it made, or refuse a row it does not know). The fresh database, with the grants
of `pg-init.sql`; set `DUMP` to the dump's name in `/backup` first (the first command reads it,
before anything is dropped):

```sh
ssh root@turing 'bash -s' <<'EOF'
set -euo pipefail
DUMP='<name>.pgdump'
cd /mnt/alpha/manifest/server/public/queer-augsburg/deployment/results
docker exec qa-pg pg_restore -l "/backup/$DUMP" >/dev/null
docker compose -p results stop qa-server
docker exec qa-pg dropdb -U qa_owner --maintenance-db=postgres --force queer-augsburg
docker exec qa-pg createdb -U qa_owner --maintenance-db=postgres queer-augsburg
docker exec qa-pg psql -X -v ON_ERROR_STOP=1 -U qa_owner -d queer-augsburg -c 'REVOKE ALL ON DATABASE "queer-augsburg" FROM PUBLIC' -c 'GRANT CONNECT, TEMPORARY ON DATABASE "queer-augsburg" TO qa_app' -c 'GRANT USAGE, CREATE ON SCHEMA public TO qa_app'
docker exec qa-pg pg_restore -U qa_owner -d queer-augsburg "/backup/$DUMP"
EOF
```

Then `bash deployment/own-auth/on-turing.sh after-restore` → `RESTORE FITS <tag>: docker
compose -p results up -d --no-deps qa-server NEXT`, and that command starts the server. The
build's migrations: the release `$W/sha` names has those of `$W/src`, the build
`pre-second-factor/` records those it recorded, the build from before the own login `0001`, the
release `$W/previous` names (a stop of `server-update` between its swap and the start) those of
its commit in turing's checkout; any other tag is taken as the release of "After the window"
when its commit descends from the release `$W/sha` names and its migrations extend those of
`$W/src`. Each refusal changes nothing:

-   after an abandon (then the plain restore of "Database" applies), and once the window is
    closed;
-   when docker does not answer, and while `qa-server` runs (the STOP says to stop it and run
    `after-restore` again, never to restore again; no `qa-server` container counts as stopped);
-   while a `server-update` stopped in its swap (the STOP lists the commands still needed, then
    `server-update` again), and without a release checked out;
-   without `QA_SERVER_IMAGE_TAG` in `results/.env`, on a tag of a commit turing's checkout does
    not have (`git fetch` first), and on any other tag than those above;
-   on a parked file that does not fit the release checked out or the tagged release (as
    "Forward again"), on a restored row whose checksum is not the build's file of its version,
    and on a row with `success = f`;
-   when qa-pg does not answer (the versions, the tables, the OID);
-   on a dump without the own login's tables under another build than the one from before it:
    "Going back" (`back1-old-server`, which starts that build), then `docker compose -p results
    stop qa-server` and `after-restore` again.

Then for each version after `0001` that `$W/src`, the tagged release, the restored rows or the
parked rows name, all decided before anything changes; what a migration makes is the tables its
file creates and the columns it adds, but for what a later migration of the same release drops or
renames:

-   Its row is restored: the build must have it. Under the recorded build the STOP names
    `server-back` (under the build from before the own login `back1-old-server`), which parks the
    row and starts that build; then `docker compose -p results stop qa-server` and
    `after-restore` again. Under a release it is a dump taken while a later one ran (the release
    of "After the window"), which goes back only under that release's tag. A parked file must
    be the restored row (otherwise refused); it then names this database
    (`sqlx-<number>.database`).
-   Its row is not restored: the file of its migration comes from `$W/src`, the tagged release or
    a release set aside (`$W/release-<sha>-…`, through turing's checkout). A parked row whose
    migration none of them has is refused, as is one that is not its release's file, a file that
    cannot be read, and a parked row of a migration that makes nothing to look for.
-   Its row is not restored, and what it makes is there (a dump `server-update` took after
    `server-back`): its parked row goes back when the build has the migration, and names this
    database either way. Without a parked row it is refused: the STOP names one an earlier run
    moved away, or says to restore a dump that has the row or to put a copy of the parked row
    back.
-   Its row is not restored, and nothing it makes is there (a dump from before the migration):
    its parked row moves to `/root/qa-own-auth/not-restored-<UTC time to the nanosecond>[-<n>]/`
    (a name taken already gets the next `-<n>`), and a build with the migration applies it at its
    start.

Some but not all of what a migration makes is refused: that is no restore into a fresh database
(a `--clean` restore keeps what the dump lacks). A failure while it writes ends with a STOP to run
it again: it decides from what is there then.

### Going back

Inside the 30 days. No step touches `users` rows; what the migrations after `0001` made stays
(the tables and columns of migration 2, and what a later one added), and the old server does
not read it. The old server refuses a database with a migration it does not know (sqlx
`VersionMissing`), and it knows `0001` alone, so the row of every later migration in
`_sqlx_migrations` is parked first.

Nor does the old server ever delete anything of the own login: only the new server's
housekeeping does, and it is stopped. So step 1 deletes, while no server runs, what the privacy
notice promises to delete within days, and what the way back has no use for: every session
(each would be live again with the new server, also one whose member logged out or reacted to
a lost device during the way back, since the old login knows nothing of them; everyone logs in
again after the next rollout anyway), every link (they expire after 10 minutes; the cooldown and
caps they count do not matter after the way back), every ceremony, the account notices that
were mailed (kept only to count the 10 minutes to the next mail) and those not mailed whose
change is older than a day (the privacy notice keeps an unsent notice a day; the new server
would mail it however old), and every notice of the four kinds the second factor's migration
added (`TotpAdded`, `TotpRemoved`, `SecondFactorsRemoved`, `TotpBlocked`), mailed or not, of
any age: a "Forward again" may bring a release from before that migration, which cannot read
them, and its mails would fail every minute for the account. It prints the counts, with how
many of those security notices were never mailed: tell the owner. What stays: passkeys, the
Authenticator-Apps (`totp_secrets`, with their keys), the `users` columns, `auth_keys` and the
other account notices of the last day not mailed yet, which go out at the new server's next
minute if it comes back within the day, and are deleted by "Forward again" otherwise. If the
own login is abandoned, they go with its tables.

1.  `bash deployment/own-auth/on-turing.sh back1-old-server` → `OLD SERVER LISTENING`. The old
    build must be at hand first: the tag day step 1 noted must name the image ID it noted
    (pulled if absent; otherwise nothing is changed and the STOP says how to tag it again).
    Then, while `qa-server` still runs, the row of every migration after `0001` that
    `_sqlx_migrations` has is copied into a new file and checked as a row: one line of six
    fields, its version, `success` `t`, a checksum of 96 hex digits. A parked file is never
    written over: a row whose file is there already ("Forward again" put the row back and left
    the file) must be the row in that file. A copy that is no such row, a file that holds
    another row (the STOP names the two to compare), a row that cannot be copied and a `qa-pg`
    that does not answer with the versions stop the step with nothing changed. Only then
    `qa-server` stops; each copy becomes the parked row of its migration, in a file of its
    own, `$W/sqlx-<version, four digits>.row` (`sqlx-0002.row` for migration 2), a file that
    is there stays as it is, and the rows are deleted in one statement. A file without its row
    is parked already, so a second run changes nothing. Then the deletion above (with
    `qa-server` left stopped when the own login's tables cannot be looked for); Interossea
    starts again with its restart policy, and only when it answers does the old server start
    (it reads Interossea's public key at its start and exits without it); it must run the
    noted image ID and log `Listening on`.
2.  `bash deployment/own-auth/on-turing.sh back2-old-web` → `OLD WEB RUNNING <digest>`. The old
    web, pinned again to O0's digest until day step 6 of the next attempt, so that neither a
    pull nor an `up` brings the new bundle back; `qa-web` must run the image ID O0 noted. The
    other new files stay: the old server ignores `auth:`, the old web is not affected by the
    permissions.
3.  Tell the members: passkeys and Authenticator-Apps made in between work again after the next
    rollout, and everyone logs in again then (step 1 deleted every session of the own login).

"Going back" also runs from the release of the second factor, or after `server-back`: step 1
parks the row of every migration after `0001`, a row `server-back` parked already stays in its
file, and "Forward again" with that release checked out puts all of them back.

**Forward again**, with the same release commit (with a fixed one, "Forward with a new
release commit" below comes first): `bash deployment/own-auth/on-turing.sh forward-again` →
`FORWARD READY: day step 2 next`. Every parked file is first held against the release checked
out in `$W/src`: it must hold the row of the version in its name (one line of six fields,
`success` `t`, a checksum of 96 hex digits), and the checksum must be that of the release's
file of that version, since a migration file, whichever it is, must never change after its
first production run. Then the server stops and exactly the parked rows of the versions that
release has go back, in ascending order; a migration of the release that is neither in
`_sqlx_migrations` nor parked is applied by the import of day step 3. A parked row of a
version the release does not have stays parked, and the step says so, also in its success
line (`FORWARD READY: day step 2 next (STILL PARKED: MIGRATION <version>)`): a newer release
applied that migration, and it is not the one checked out. Once that release is checked out
("Forward with a new release commit"), "Forward again" puts those rows back beside the ones
that are in the table. Account notices not mailed whose change is older than a day go. No
session of the own login is left to end: "Going back" step 1 deleted them all, and the old
server makes none. Then day step 2 again (a new checked dump: members wrote in between), day
step 3 (only users without an address get one, the others count as `unchanged`), day steps 4
to 7 and day step 9. The web keeps O0's digest until day step 6 replaces it with the release's
tag. It refuses, with nothing changed and `qa-server` left running: once the own login was
abandoned; before day step 1 (no way back kept); while `QA_SERVER_IMAGE_TAG` is not the tag
day step 1 noted (the new server runs: there is nothing to go forward to again before "Going
back"); when no release is checked out, or the checkout's migrations cannot be listed or are
not an unbroken `0001`, `0002`, … (a gap, fewer than these two, or a file that is no
`<four digits>_<name>.sql`); on a parked file that is not the row of its version, on a file
of the release that cannot be read, and on a parked row whose checksum is not that of the
release's file; when `qa-pg` does not answer with the versions; and when `_sqlx_migrations`
has a migration the release does not have (its server would refuse the database): "Going
back" step 1 parks that row, then "Forward again" once more. With `qa-server` stopped it
stops only when `qa-pg` does not answer then, with the versions or about the own login's
tables.

**Forward with a new release commit**: the usual reason for going back is a bug, and the next
attempt is then another commit. O1 refuses while a release is checked out, day step 1 while
`pre-own-auth` exists, and O2's checksums are those of the old release's files. So, after
"Going back" steps 1 and 2:

1.  `bash deployment/own-auth/on-turing.sh new-release-set-aside` → `RELEASE <old sha> SET ASIDE IN
    <directory>: O1 AND O2 FOR THE NEW COMMIT NEXT`. The old release goes aside into
    `$W/release-<old sha>-<UTC time>` (its rendered files, sha, image IDs, O2's checksums and the
    reports; a release can go aside more than once); its checkout and import image are removed.
    `pre-own-auth` stays: it is the state from before the own login, the way back of every attempt.
    Refuses before day step 1 (no `pre-own-auth`) and while `qa-server` does not run the tag from
    before the own login.
2.  O1 with the new commit's short sha. It stops when the commit changes the file of a
    migration whose row is parked. A migration the commit adds needs nothing here: the import
    of day step 3 applies it.
3.  O2 again, and O3 for a new dry run if the import tool changed. The live files are now the
    old release's, so O2 shows only what the new commit changes.
4.  `bash deployment/own-auth/on-turing.sh new-release-files` → `NEW RELEASE FILES IN PLACE,
    WEB ON O0'S DIGEST (<image ID>)`. The new release's files in place of the old one's, the
    web kept on O0's digest; refuses a file changed since O2.
5.  "Forward again" above, then day steps 2 to 7 and day step 9, as for the first attempt.

### Abandoning the own login

When the own login is not to come back, after "Going back" steps 1 and 2 (Interossea is the
login again, `qa-server` runs the tag from before):
`bash deployment/own-auth/on-turing.sh abandon --drop` → `OWN LOGIN DROPPED`. Drops, in one
transaction and without `CASCADE`, everything the own login's migrations made. Migration 2: its
tables (sessions, links, passkeys, account notices, ceremonies, the server's keys), its types,
functions and index, and its columns of `users` (login email, verification, creation, last
login, passkey handle). The migration of the second factor, only when it was applied, which
`abandon` tells by its table `totp_secrets` (its row cannot tell: like migration 2's it is
parked by then, by the same "Going back" step 1 or by an earlier one): its functions, that
table with the keys of the Authenticator-Apps, and its type; its columns go with migration 2's
tables (of `sessions`: the second factor, the id for the API and the device of the login, with
their constraints; of `account_notices`: whether a notice is of the account's first second
factor). Anything else that depends on them fails the whole transaction.
Afterwards the schema is the one of `0001` alone. It counts what it drops and
notes `$W/abandoned` (after which "Forward again" and the cleanup of "After the window"
refuse). Then it removes `/backup/own-auth` from the backup volume and says so: the dump of
Interossea that O3 and day step 3 wrote for the rollout holds every Interossea login email,
nothing refreshes it, and the cleanup, the one other step that removes it, refuses from here
on; Interossea's weekly dump in `/backup/interossea` goes on. Last it names every dump that
still holds the own login's tables: each dump of day step 2 or `server-update` and the weekly
`queer-augsburg.pgdump` whose table of contents has them. Those in the volume go by hand
(`docker run --rm -v qa-backup:/backup postgres:18.6-alpine rm /backup/<name>.pgdump`); the
S3 archives uploaded since day step 2 (with `/backup/own-auth`: since O3) go only with the
bucket's lifecycle rule, and what the operator's backup array and turing's mirror copied in
that time with their own retention ("Backups off-host"). It refuses, with nothing dropped,
without `--drop`, before day step 1, while `qa-server` runs another tag than the one from
before, while the row of a migration after `0001` is in `_sqlx_migrations`, and when `qa-pg`
does not answer (with the versions, or about the own login's or the second factor's tables).
Then the release that removes the own login's code and migrations goes through as a release of
its own; until it is deployed, no server image from the own login on may start (it would apply
them again).

What stays on turing after it, in `/root/qa-own-auth`: `abandoned` (the two refusals above
read it), `pre-own-auth/` (the tag, the image ID and the three files from before) and
`pre-second-factor/` (the record of `server-update`, if it ran), the reports (`check.txt`,
`import.txt`, `import-again.txt`: counts, no address), the parked rows (`sqlx-<version>.row`
with their `sqlx-<version>.database`, which nothing puts back any more, and any
`not-restored-<UTC time to the nanosecond>[-<n>]/` of `after-restore`), O0's records `web-image` and
`docker-compose.before-web-pin.yml`, the lists `dumps` and `dumps-uploaded`, the release's
records (`sha`, `release-images`, `o2-compared.sha256`, a `previous` of a stopped
`server-update`), the rendered files (`staged`, any `release-<sha>-<UTC time>/`) and the
release's worktree `src`; outside it the import image `qa-migrate:<short sha>` and those of the
releases `server-update` set aside. No step removes them (the cleanup refuses). Once the release
that removes the own login is deployed they go by hand:
`git -C /mnt/alpha/manifest/server/public/queer-augsburg worktree remove /root/qa-own-auth/src`,
`docker image rm qa-migrate:<short sha>` for the sha in `/root/qa-own-auth/sha` and for each
`release-<sha>-…` directory, then `rm -rf /root/qa-own-auth`.

### Login support

From day step 4 on, for the owner, on turing's database; every value goes to psql as a
variable or to the tool as an argument, never into SQL text, and only `without-login-email`
prints addresses (contact addresses, to your terminal):

-   `bash deployment/own-auth/on-turing.sh login-support account <address>`: the account of a login
    address, or the member whose contact address it is (`account_needs_board`): user id, verified or
    not, created, last login, its sessions, passkeys (id, name, created, last used), its
    Authenticator-App (a line `Authenticator-App: none`, `unconfirmed (set up …, waiting for its
    first code)` within the 15 minutes a setup waits, `unconfirmed (set up …, no longer waiting: the
    next hourly purge removes it)` after them, `confirmed <when>` or `blocked until <when> (too many
    wrong codes)`: 10 wrong codes in the 24 hours since the first, as the server counts them; never
    the key; only on a database with the second factor's migration), the links of the last day
    (created, used, expired, open) and the account notices not mailed yet. The sessions are counted
    as the server reads them: `<n> logins`. Of an account that has a second factor, a session that
    proved none is no login although it has not ended; each such session is named with its id, how
    it was made and when. The command asks the database's `session_is_login()`, not the server that
    runs. A database that never had the second factor's migration has no function and no such
    sessions: every live one is a login. During a way back, the older server runs on a database that
    keeps the function (only the migration's row is parked): it takes every live session for a
    login, while this count is what the newer server reads after going forward. And `delete-passkey`
    ends such sessions already then, which is the safe side.
-   `bash deployment/own-auth/on-turing.sh login-support without-login-email`: users who matter
    (capabilities, approved members) without a login email (day step 8).
-   `bash deployment/own-auth/on-turing.sh login-support revoke-sessions <user id>`: ends every
    live session of the account, under the account's row as the server's "überall abmelden"
    does; the next request is logged out, an open editor closes at the server's next
    permission check.
-   `bash deployment/own-auth/on-turing.sh login-support delete-passkey <user id> <passkey id>`:
    deletes one passkey (a lost device) as the server's own delete does, with its locks: it
    locks the passkey first, so a login that checks the passkey at that moment finishes
    before, then the account. It ends the sessions that name the passkey, that login's
    included, and the account's sessions that proved no second factor, which would be logins
    again once the account's last second factor is gone; it prints how many of each and
    queues the "Passkey … entfernt" mail. On a database without the second factor's migration
    it ends the sessions that name the passkey only.
-   `bash deployment/own-auth/on-turing.sh login-support remove-second-factors <user id>`: for a
    member who lost every second factor (no recovery codes exist: the board is the one way
    back), once the board has checked who is asking (below). In one transaction, with the
    locks of a login in its order (the passkeys, the Authenticator-App, then the account, so a
    login that runs at that moment finishes first and its session ends too): it ends the
    sessions that proved a second factor or name a passkey and those that proved none, deletes
    every passkey and the Authenticator-App (also one waiting for its code) and queues the
    mail "Zweiter Schritt der Anmeldung bei Queer Augsburg vom Vorstand entfernt" to the login
    email when a passkey or a confirmed app went. It prints `second factors removed: <n>
    passkeys, Authenticator-App <removed|removed (unconfirmed)|none>, <the mail goes out with
    the server's next minute|no mail: the account had no second factor>; sessions that proved a
    second factor ended: <n>, sessions that proved none ended: <n>`. From then on the member
    logs in by the link alone and can set a factor up again under "Ich". A second run removes
    nothing and mails nothing.
-   It, and `change-login-email --remove-second-factors` below, write a notice of a kind that
    the server from before the second factor cannot read (its mails would fail every minute for
    the account), so both run only while a server runs that can read it, however that release
    came: the migration that adds the notice's kind (found by what its file says) has its row
    in `_sqlx_migrations` with `success = t`, and `qa-server` runs the release `$W/sha` names,
    by its tag and its recorded image ID; or a migration beyond the last of the release checked
    out is applied (the release of "After the window" runs); or `after-window-cleanup` has left
    `/root/qa-own-auth.window-closed`, which names that migration (no `$W` then). Otherwise
    both refuse with nothing changed: after `server-back` (the recorded build runs), while
    `server-update` has not started the new server yet, while the migration's row is parked,
    and when more than one migration adds the kind. `remove-second-factors` holds that row
    `FOR KEY SHARE` in its transaction, so `server-back` cannot park it meanwhile; a row gone
    since the check ends with a STOP that nothing was changed. `--remove-passkeys` removes the
    passkeys alone on an image from before the second factor. A deadlock (a login that took its
    locks out of their order) ends with a STOP that nothing was changed: run it again.
-   **Who is asking**, before `remove-second-factors` or a `change-login-email` for someone who lost
    their mailbox. A mail from the login address alone proves nothing: whoever holds that mailbox is
    who the second factor stands against. Rule 1: the request comes from the member's contact
    address (`members.email` on the admin page) and is answered there, and a board member calls the
    member at the phone number of the member record on the admin page and hears the request in
    person. Rule 2: when the contact address is the login address, the mail proves nothing and only
    the call counts. Rule 3, for an account without a phone number or without a member record: the
    person asks in person, and the board member or the owner (the club's IT officer) knows the
    person and that the login address is theirs, or compares an official ID with the member record's
    name; without a member record only the first counts.
-   `bash deployment/own-auth/on-turing.sh login-support delete-account <user id>`: the deletion
    the privacy notice promises on request for an account without membership. In one
    transaction: the `users` row with its sessions, passkeys, Authenticator-App, ceremonies and
    account notices, and the links to its login email; it prints how many of each, no address
    (`deleted: <n> sessions, <n> passkeys, <n> Authenticator-Apps, <n> ceremonies, <n> account
    notices, <n> links`; without the second factor's migration there is no app to count). It
    takes its locks in the order a login takes them (the passkeys, the Authenticator-App, the
    links, then the account; the app's confirmation and removal take the app's row before the
    account's too), so a login or a change of the app that runs at that moment finishes first
    and what it wrote goes too. It refuses, with nothing changed, an account with capabilities
    (remove them on the admin page or by SQL first) and every account that has a member record,
    whatever its status: the record would go with the account (the cascade). The STOP names the status. A running membership
    or an application (`Approved`, `Pending`, none) ends by the board's decision first. An
    ended one (`Left`, `Rejected`, `Expelled`) is refused as well: the privacy notice keeps
    member data for the time of the membership and longer where the law requires it, and
    `original_users` keeps the first submission besides. **Open with the owner: what happens
    to the member record of an ended membership when the account is to be deleted.** Until
    that is decided no step deletes such an account, and the request goes to the board. The
    user id comes from `login-support account <address>`.
-   `bash deployment/own-auth/on-turing.sh login-support change-login-email <user id> <address>
    [--revoke-sessions] [--remove-second-factors | --remove-passkeys]`: gives the account another
    login email, or its first one. Runs `change-login-email` of the server image `qa-server` runs
    (it ships in `server/Dockerfile`, so it always matches the schema) as a one-off container:
    `docker run --rm --network qa-pg -e DATABASE_URL --entrypoint /app/change-login-email
    ghcr.io/firstdorsal/queer-augsburg-server:<tag> --user <user id> --email <address> […]`, with `qa_app`'s
    database URL in the environment, never on the command line. The new address is unverified until
    the first link to it, links not yet used to the old address expire, and the old address gets a
    mail that the login email changed (from the server's next minute). `--revoke-sessions` ends
    every session; `--remove-second-factors` deletes every passkey and the Authenticator-App, the
    sessions that proved one and those that proved no second factor, and the new and the old address
    get a mail that the board removed them: both for an address someone else may control. The step
    hands each flag to the tool as typed, and the image decides: one with the Authenticator-App
    takes `--remove-second-factors` and refuses `--remove-passkeys` (exit 2, the step stops with
    "refused"); one from before it, which `qa-server` runs during a way back to release `3fff8c39`,
    takes `--remove-passkeys` (it removes the passkeys only) and refuses the other. It prints `LOGIN
    EMAIL CHANGED sessions_revoked=<n> passkeys_removed=<n> authenticator_app_removed=<yes|no>
    old_address_told=<yes|no …>` (never an address or a secret) or `LOGIN EMAIL UNCHANGED …`; an
    address another account has, one that cannot receive our mail and an unknown user stop the step
    with nothing changed.

**"The link does not arrive"**, in this order: `login-support account <address>` shows whether
there is an account (none: the member logs in with another address than the one asked for, or
the member's contact address has no login email yet, `account_needs_board`) and whether links
were made in the last day (none: the request did not reach the server, or a limit answered
`429 rate_limited`, which the login page shows as "Zu viele Versuche …"). A link made but no
mail: `docker logs qa-server` names `auth: login mail failed (<kind>)` (the kind of failure,
never the address) or `auth: mail budget used up`; then mailcow's log on turing for mail from
`no-reply@queer-augsburg.de`; then the member's spam folder. A link is used once and lasts 10
minutes: a used or expired one is `used …` or `expired unused` in the list, and the member asks
for a new one.

### After the window

One release, after 30 days. **First the mail settings move**: `qa-server.yml`'s own `mail:`
block reads `interossea.server.mail.*` of `config.yml`, and `qa-server`'s `MAIL_PASSWORD` is the
secret `INTEROSSEA_MAIL_PASSWORD` (which `qa-mattermost` reads too). They become a key of their
own (e.g. `qa.server.mail`) and a secret of their own (e.g. `QA_MAIL_PASSWORD`, in turing's
`config.yml` and `.env` before the release is rendered there); deleting the `interossea:` block
before that breaks rendering, or drops the SMTP settings of the only login left.
`deployment/tests/templates.sh` checks where the block reads them today.

Then the release removes: the legacy routes (`get_assertion_validity_seconds`,
`get_session_cookie`, `create_own_user`), the CORS header `interosseauserassertion` and the key
`auth.interosseaLegacyRoutes` of `qa-server.yml` that turns them on; the
priority-1 routers; the services `qa-interossea-web`, `qa-interossea-server` and
`qa-interossea-db` with the network `qa-interossea-server`, `INTEROSSEA_INTERNAL_URL`, the
`backup-interossea-db` job and its `depends_on`; the secret
`MONGODB_ROOT_PASSWORD_INTEROSSEA`; `interossea-db-uri` in `admin.yml`; the `interossea:`
blocks of `config.yml` and `qa-server.yml` and the old `dev` keys; the Interossea keys of
`qa-web-ui.yml` and `web/public/config.json`; the Interossea host in `CSP_CONNECT_SRC`;
`templates/email-templates/login`, the Interossea lines of `render.sh` and
`templates/config/interossea-*`. And what the cutover's "After the window" left to this
release (see there): the `migration_hashes` table, by a migration after every migration of the
own login (the own login's "Going back" is over by then), and the `mongo-source` feature with
`import-login-emails`, `server/Dockerfile.migrate` and the feature's CI steps.
`change-login-email` stays: it is in the server image.

The same release drops what the release of the second factor keeps only for a server from
before it: the table `auth_keys`, the ceremony kind `DiscoverableAuthentication` and the session
method `Passkey` (by a migration after the second factor's). After it, `3fff8c39` does not start
on the database, so it comes only once the way back of `server-back` is no longer wanted. That
migration only drops: `deployment/tests/turing-blocks.sh` holds every migration after `0001` to
the plain forms `after-restore` reads (a `CREATE TABLE <name> (` line, columns as
`    ADD COLUMN <name> …` under an `ALTER TABLE <name>` line), and requires a `CREATE TABLE` line.
That commit teaches both a migration that only drops: the rule takes `DROP TABLE <name>;` and
`    DROP COLUMN <name>` as its forms, and `after-restore` decides such a migration by what it
drops (already, what a later migration drops or renames does not count as made by the one
before it).

Compose never removes a named volume, nor a container whose service left the file (without
`--remove-orphans`), so once that release runs, what the rollout left on turing goes by a step
of its own: `bash deployment/own-auth/on-turing.sh after-window-cleanup '<archive key>'
[--seen-in-bucket]` → `ROLLOUT LEFTOVERS REMOVED, ARCHIVED IN <archive key>`. It removes
the Interossea dumps of the backup volume (`/backup/own-auth` holds every Interossea login
email, `/backup/interossea` the weekly ones), the dumps of day step 2 and `server-update`, the
volumes `qa-interossea-db` and `qa-interossea-keys` (Interossea's accounts and keys), the
import images of the release and of every release set aside, each once and where it is there
(`server-update` keeps the one of the release it sets aside), the release's worktree
(registered in turing's own checkout) and `$W` with the reports, the parked rows and the way back of
`server-back` (`pre-second-factor`; O0's digest is no tag, nothing to untag). It leaves
`/root/qa-own-auth.window-closed`, by which login support knows that every server that can start has
the second factor. From then on turing's volumes hold none of them. The S3 archive does, until the
lifecycle rule deletes it, and it is the copy to restore from; the operator's backup array and
turing's mirror keep what they copied before (the volumes and `/root/qa-own-auth`) as long as
"Backups off-host" says. So it removes nothing before:

-   no `qa-interossea-…` container is left (else
    `docker compose -p results rm -sf qa-interossea-web qa-interossea-server qa-interossea-db`);
-   `config/ofelia.conf` no longer has the `backup-interossea-db` job and `qa-ofelia` started
    after that file was last written (ofelia reads its config only when it starts; else
    `docker compose -p results up -d --no-deps --force-recreate qa-ofelia`): otherwise the
    weekly job brings every Interossea login email back within a week, and the next upload
    archives it again;
-   every dump `$W/dumps` lists (those of day step 2 and of `server-update`) is recorded as
    uploaded by day step 9 (one whose upload failed, or one a later "Forward again" made, may
    be the only copy of the database from before a release changed members' rows);
-   `_sqlx_migrations` has a migration beyond the last one of the release checked out: the
    release of "After the window" adds one, and before it `server-back` and "Going back" still
    lead to servers that need what the cleanup removes;
-   the archive named, `[<time>]_QA-Backup.7z` as the backup job names it, began after every
    dump it removes was written (its name's time is when the upload started reading the
    volume: take the first weekly archive after the release), and the bucket confirms the key
    (asked from `qa-backup` with its own credentials; when its policy refuses that, check the
    key in the bucket by hand and add `--seen-in-bucket`);
-   the own login was not abandoned (Interossea is the login then, and nothing of it goes).

### Tests

-   `deployment/tests/turing-blocks.sh`: what runs on turing through `bash -s` (the README's
    blocks and each step as `on-turing.sh` streams it) is valid bash, reads no stdin by
    accident, reads compose's images whole and matches the web's image line at any
    indentation; each step stops at its first failure, refuses to run alone, documents and ends
    with its success line; this index names every step and no other; `server/migrations-sql/`
    holds an unbroken `0001`, `0002`, … as O1 takes it, and no step asks `_sqlx_migrations` for
    a migration after `0001` by its number (a step that did would leave the next migration's
    row in the table on the way back); every migration after `0001` creates its tables and adds
    its columns only in the plain forms `after-restore` reads (`CREATE TABLE <name> (` on a line
    of its own and at least one such line, no `UNLOGGED`/`TEMP` table, `    ADD COLUMN <name> …`
    under an `ALTER TABLE <name>` line of its own, no `ADD <name>` without `COLUMN`; the
    drop-only migration of "After the window" needs the rule and `after-restore` taught its drop
    forms in that commit), and the rule catches each wrong form in a migration of its own; the
    lifecycle rule above is valid JSON once its placeholder is filled; "Server updates until
    After the window" names the rehearsal.
-   `deployment/tests/own-auth-drill.sh`: every step against stand-ins for docker, git, curl,
    date and sleep (docker's reads stdin on `exec -i` as docker does, and keeps image IDs per
    tag, registry and container; its server migrates at its start as sqlx does, refusing an
    applied migration its release does not have or one whose checksum differs, which the drill
    checks of the stand-in itself), fed to `bash -s` as `on-turing.sh` sends it: what it does,
    each STOP with nothing changed, twice in a row where that matters, on compose files with
    four-space and two-space indentation and, with mows-cli (`MPM`), on the one `render.sh`
    renders from a production-like config. O1's rule for the migrations, the parking and the
    restore run on releases with `0001` and `0002` alone, with the migrations of
    `server/migrations-sql/` and with one more: every later row in its own file, a second
    way back, a row parked before the others, a copy that is no row and a parked file that is
    not the table's row (refused while `qa-server` runs), a parked file that is not the row of
    its version, a release older than a parked row and then the newer one, a changed file of a
    parked version, a restore that loses the database halfway. `server-update`, on each compose
    file: it pulls, checks out, builds, writes the record (after the build, before the old
    release goes aside), sets the old release aside, dumps and only then starts, and the new
    server applies its migration; its refusals with nothing changed (after an abandon, another
    build, the same release, a record that does not fit, qa-pg not logging tersely by the server
    or a role, a missing image, a cut-off checkout or rendered files, migrations that do not
    fit); a rendered file that differs (compose file, `config/`, `email-templates/`, `data/`;
    not the backup job's state), a failed build and changes in the old worktree, with checkout
    and rendered files removed again; a stop in the swap, which names what is left; a failed dump
    check (the dump removed from the volume, none listed, nothing started, and a second run on the
    same release); a tag pushed again (not started) and a server without its start lines, each
    with its way out. `server-back`: the rows the recorded build lacks parked and the notices
    deleted in one statement, each named by user id and kind, twice; its refusals with nothing
    changed; a failed transaction and an old server that does not listen, each with its way out
    and `server-update` of the release after it. Then `server-back` and `server-update` of the
    same release (its parked row back after the dump) and of a fixed one; a fix release straight
    from the second factor's release with the record unchanged and `server-back` from it; and
    `server-back`, "Going back", "Forward again", day step 4. Day step 4 after `server-back`,
    day steps 2 to 4, O1 and the set aside after an abandon, and day step 2 while qa-pg does not
    log tersely refuse with nothing changed. Login support's refusals for `remove-second-factors`
    and `change-login-email --remove-second-factors` (the build from before running, the old
    server under the new tag, the migration parked or failed, a release without it, a gap,
    docker not answering, no release checked out), both passing after the cleanup and on a
    release that came by the day steps, and a deadlock's STOP. A release set aside twice (A, B,
    A, C) and the cleanup removing each import image once; the cleanup refusing before the
    release of "After the window", and its marker.
-   `deployment/tests/own-auth-sql.sh`: the steps' SQL on Postgres 18.6 with every migration of
    `server/migrations-sql/` (CI runs it in the image of `qa-pg`): what "Going back" step 1 deletes,
    keeps and parks (also after "Forward again", when each row is in the table and in its file),
    "Forward again" (also with a release whose migration file changed, and with a release checked
    out that has `0001` and `0002` alone, then with the one that has them all), day step 4's
    question to `_sqlx_migrations`, `after-restore` on restores into a fresh database (the release
    on `server-update`'s own dump, the recorded build on a dump with the later rows and the build
    from before the own login on it, each with the step that parks the rows and starts that build in
    between, a dump from before the second factor, a `--clean` restore, a dump without the own
    login; each ends with the build's migrations accepted as sqlx takes them: no row with `success =
    f`, every row the build's file with its checksum, every missing migration applied as `qa_app`),
    `abandon` (afterwards the schema is the one of `0001` alone, object for object: with every
    migration applied, with the later rows parked before migration 2's, and with migration 2 alone),
    and login support on rows of every kind, values that would break SQL included (`account`,
    `delete-passkey` and `delete-account` also with migration 2 alone), `account`'s line for each
    state of an Authenticator-App, never its key; also `revoke-sessions` while a registration of the
    account's first passkey has marked its session and not yet ended the others, `delete-passkey`
    while a login that proves the passkey holds its row, and `delete-account` on a member record of
    every status, while a membership of the account is being saved, while a login of the account,
    with a passkey as second factor or by the link alone, holds its passkeys and its link and has
    not taken the account's row yet, and while the confirmation of its Authenticator-App holds the
    app's row. `remove-second-factors`: what it ends, removes and queues, twice, an app never
    confirmed, a confirmed app alone, its refusals, and while a login that proves a passkey, the
    registration of a first passkey or the confirmation of an app holds its locks. `server-back`
    deletes exactly the unmailed notices of the second factor, names each, and nothing else; "Going
    back" step 1 deletes every notice of those kinds; both name exactly the kinds Postgres has after
    every migration less those after `0001` and `0002` alone (`pg_enum`). `log_errors_tersely`
    refuses the default and a role's or the database's setting.
-   `deployment/tests/templates.sh`: the templates of this section; its rendered part needs
    mows-cli and is a merge precondition (`--render`). It also renders the tree production's
    files come from (`1f60178`) and stops on any difference O2's list above does not have.
-   `deployment/tests/update-deployment.sh`: turing's edits of `config.yml` survive an update.
-   `server/tests/auth_store.rs` runs the deletion of "Going back" step 1, read from
    `back1-old-server.sh`, on rows the server wrote; `server/src/auth/mod.rs` holds the start
    lines `check_started_server` of `lib.sh` requires and the block `login-support account`
    reads to the server's own; `server/tests/auth_schema.rs` the parking
    of the rows, once for every older server there is (one that knows the first migrations
    only refuses the database with the rows of the later ones and starts without them, and with
    the rows back the migrator has nothing to do; each row's checksum is the SHA-384 of its
    file, which O1 and "Forward again" compare).

## Rolling back the server

Dependency updates do not change what is stored: an older image reads and writes the data as
before. Go back by setting the previous tag ("Server image"). Since the Postgres cutover that
works only for tags from the cutover commit on: an older server reads MongoDB, and going back
that far is "Going back" of the cutover, inside its window. **Since the own login, only tags
from its release commit on**: an older server refuses the database with migration 2
(`VersionMissing`), and going back that far is "The own login" → "Going back", inside its
window. The same holds for every later migration: a tag from before it does not start. Back
from the release of the second factor to the own login's `3fff8c39` is `server-back` ("The own
login" → "Server updates until After the window"): it parks the rows of the later migrations
and deletes the notices `3fff8c39` cannot read.

**Going back behind the documents** needs MongoDB: a server from before the documents is older
than the Postgres cutover, so first "Going back" of the cutover (R1 or R2, inside its window),
then, on the old compose file, this. An older server cannot read a user holding a capability
it does not know, so those users could no longer log in and the member list fails. So in this
order:

1.  Remove the capability from everybody; the count must be 0:

    ```sh
    ssh root@turing 'bash -s' <<'EOF'
    docker exec qa-db bash -c 'mongosh --quiet --port "${MONGODB_PORT_NUMBER:?}" -u root -p "$MONGODB_ROOT_PASSWORD" --authenticationDatabase admin queer-augsburg --eval "
    printjson(db.users.updateMany({capabilities: \"UpdateDocuments\"}, {\$pull: {capabilities: \"UpdateDocuments\"}}));
    print(db.users.countDocuments({capabilities: \"UpdateDocuments\"}))"'
    EOF
    ```

2.  In `results/docker-compose.yml`, the `qa-server` image (the digest R1 put there) becomes
    `firstdorsal/queer-augsburg-server:pre-documents`; `docker tag firstdorsal/queer-augsburg-web:pre-documents firstdorsal/queer-augsburg-web:latest`;
    then `docker compose -p results up -d --no-deps --force-recreate qa-server qa-web`
    without a `pull`. The old image stops with SIGKILL again, which no longer matters then.
3.  The compose edits can stay. The document collections stay too, and an older server ignores them.

Stored meetings keep fields an older server does not know; it ignores them when reading,
and drops them when it saves such a meeting. After going back to a server without
`place_to_be_announced`, meetings with "Ort wird noch bekanntgegeben" show "Ort unbekannt"
and must be edited again once the newer server is back.

A server from before hybrid meetings reads only one part of a hybrid meeting (list them with
the query above before going back):

-   at a place and online: shown as online only; saving it drops the place,
-   "Ort wird noch bekanntgegeben" and online: shown as "Ort wird noch bekanntgegeben" only,
    without the online details; saving it is refused (422) until one of the two is removed.

An old web against the new server reads hybrid meetings the same way. It keeps the place of
a hybrid meeting when it is saved, but refuses to save one whose place is to be announced.
