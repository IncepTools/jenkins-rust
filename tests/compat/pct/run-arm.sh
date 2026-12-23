#!/usr/bin/env bash
# Run the Plugin Compatibility Tester (PCT) for some plugins in one "arm" of the comparison
# described in tests/compat/README.md.
#
#   run-arm.sh <arm> <plugin>...
#
# Arms:  base     the test war bundles the adapters' dependencies, no adapters
#        off      + the five adapter plugins, left at their defaults (off)
#        stage1   + adapters configured SHADOW / OBSERVE, own services
#        stage2   + adapters configured VERIFY / DELIVER, own services
#        primary  + adapters configured PRIMARY / DELIVER, fingerprint storage selected
#
# Expects (setup.sh makes them) in $WORK: tools/pct.jar, megawar.war, mega-plugins/,
# adapters/*.hpi, hook/init.groovy, and the service images jr-<svc>:$IMAGE_TAG.
# Every service port is bound to 127.0.0.1. Results go to $RESULTS/<arm>/<plugin>/
# (default $WORK/results). Environment: IMAGE_TAG, MVN, FORKS (surefire forkCount, default 2),
# EXTRA_D (space-separated extra Maven properties).
set -euo pipefail

arm=${1:?arm}
shift
WORK=${WORK:-$HOME/pct-work}
IMAGE_TAG=${IMAGE_TAG:?IMAGE_TAG, for example pct-66e4ee4}
MVN=${MVN:?MVN, path to a Maven 3.9 binary}
FORKS=${FORKS:-2}
RESULTS=${RESULTS:-$WORK/results}
# Extra Maven properties for the test run, for example "test=SomeTest" for a pilot.
read -r -a EXTRA <<< "${EXTRA_D:-}"
HERE=$(cd "$(dirname "$0")" && pwd)
# Arms run in parallel and share ~/.m2: let Maven's resolver lock the local repository. A
# download that stalls fails after 2 minutes instead of the resolver's default 30 (one stalled
# connection held an arm for 30 minutes in the first run); the next pass retries the plugin.
export MAVEN_OPTS="${MAVEN_OPTS:-} -Daether.syncContext.named.factory=file-lock -Daether.syncContext.named.nameMapper=file-gav -Daether.connector.requestTimeout=120000"

case $arm in
  base) idx=0 stage=off ;;
  off) idx=1 stage=off ;;
  stage1) idx=2 stage=stage1 ;;
  stage2) idx=3 stage=stage2 ;;
  primary) idx=4 stage=primary ;;
  *) echo "unknown arm $arm" >&2; exit 2 ;;
esac
port() { echo $((21000 + idx * 100 + $1)); }

services_up() {
  local events_mode=observe
  [[ $stage == stage2 || $stage == primary ]] && events_mode=deliver
  mkdir -p "$WORK/svc-config/$arm"
  sed "s/^mode = \"observe\"/mode = \"$events_mode\"/" "$WORK/src/config/jr-events.container.toml" \
    > "$WORK/svc-config/$arm/jr-events.toml"
  local n i
  for n in logd:1 artifacts:2 fingerprints:3; do
    i=${n##*:} n=${n%%:*}
    docker run -d --name "jrpct-$arm-$n" \
      -p "127.0.0.1:$(port $((i * 10))):74${i}0" -p "127.0.0.1:$(port $((i * 10 + 1))):74${i}1" \
      "jr-$n:$IMAGE_TAG" > /dev/null
  done
  docker run -d --name "jrpct-$arm-events" \
    -p "127.0.0.1:$(port 40):7440" -p "127.0.0.1:$(port 41):7441" -p "127.0.0.1:$(port 42):7442" \
    -v "$WORK/svc-config/$arm/jr-events.toml:/etc/jr/config.toml:ro" \
    "jr-events:$IMAGE_TAG" > /dev/null
  local s
  for s in 10 20 30 40; do
    for _ in $(seq 50); do curl -sf "http://127.0.0.1:$(port $s)/healthz" > /dev/null && break; sleep 0.2; done
  done
}

services_down() {
  local out=$1 n
  for n in logd artifacts fingerprints events; do
    docker ps -a --format '{{.Names}}' | grep -qx "jrpct-$arm-$n" || continue
    docker logs "jrpct-$arm-$n" 2>&1 | gzip > "$out/service-$n.log.gz" || true
    docker rm -f "jrpct-$arm-$n" > /dev/null
  done
}

metrics() {
  local out=$1 s
  for s in logd:10 artifacts:20 fingerprints:30 events:40; do
    curl -sf "http://127.0.0.1:$(port ${s##*:})/metrics" > "$out/metrics-${s%%:*}.txt" || true
  done
}

# The plugins every adapter needs at run time (required dependencies only).
mapfile -t closure < <(python3 "$HERE/closure.py" "$WORK/mega-plugins" credentials plain-credentials workflow-api)

for plugin in "$@"; do
  out="$RESULTS/$arm/$plugin"
  if [[ -f $out/done ]]; then echo "skip $arm/$plugin (done)"; continue; fi
  mkdir -p "$out"
  run="$WORK/runs/$arm/$plugin"
  mkdir -p "$run"

  # The war the plugin's JenkinsRule boots (jth.jenkins-war.path): core plus WEB-INF/plugins.
  stagedir="$WORK/stage/$arm"
  mkdir -p "$stagedir/WEB-INF/plugins"
  rm -f "$stagedir"/WEB-INF/plugins/*.hpi
  for p in "${closure[@]}"; do
    [[ $p == "$plugin" ]] && continue
    cp "$WORK/mega-plugins/$p.jpi" "$stagedir/WEB-INF/plugins/$p.hpi"
  done
  if [[ $arm != base ]]; then
    cp "$WORK"/adapters/*.hpi "$stagedir/WEB-INF/plugins/"
  fi
  # One war per arm, rebuilt for each plugin (the plugin under test is never bundled).
  testwar="$WORK/wars/$arm.war"
  mkdir -p "$WORK/wars"
  cp "$WORK/tools/jenkins.war" "$testwar"
  (cd "$stagedir" && zip -q -r "$testwar" WEB-INF/plugins)
  ls "$stagedir/WEB-INF/plugins" > "$out/test-war-plugins.txt"

  args=(-D "jth.jenkins-war.path=$testwar"
        -D "jenkins.util.groovy.GroovyHookScript.ROOT_PATH=$WORK/hook"
        -D "jr.pct.stage=$stage"
        -D "forkCount=$FORKS")
  for e in "${EXTRA[@]}"; do args+=(-D "$e"); done
  if [[ $stage != off ]]; then
    services_up
    args+=(-D "jr.pct.addr.logd=127.0.0.1:$(port 11)"
           -D "jr.pct.addr.artifacts=127.0.0.1:$(port 21)"
           -D "jr.pct.addr.fingerprints=127.0.0.1:$(port 31)"
           -D "jr.pct.addr.events=127.0.0.1:$(port 41)")
  fi

  start=$(date +%s)
  set +e
  java -jar "$WORK/tools/pct.jar" test-plugins \
    --war "$WORK/megawar.war" --working-dir "$run" --include-plugins "$plugin" --mvn "$MVN" \
    "${args[@]}" > "$out/pct.log" 2>&1
  rc=$?
  set -e
  echo "rc=$rc seconds=$(( $(date +%s) - start ))" > "$out/rc"

  if [[ $stage != off ]]; then metrics "$out"; fi
  services_down "$out"
  # Keep the reports and logs, then let Maven clean the build output to save disk.
  find "$run" -path '*/target/surefire-reports/*' \( -name 'TEST-*.xml' -o -name '*-output.txt' \) \
    -exec cp --parents {} "$out/" \; 2>/dev/null || true
  find "$run" -maxdepth 3 -name '*.log' -exec cp {} "$out/" \; 2>/dev/null || true
  for pom in "$run"/*/pom.xml; do
    [[ -f $pom ]] && (cd "$(dirname "$pom")" && "$MVN" -q -o clean > /dev/null 2>&1 || true)
  done
  # Only a run that produced test reports counts as done; anything else is retried next time.
  if find "$out" -name 'TEST-*.xml' -print -quit | grep -q .; then touch "$out/done"; fi
  echo "$arm/$plugin rc=$rc"
done
