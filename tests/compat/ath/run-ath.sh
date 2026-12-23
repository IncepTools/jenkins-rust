#!/usr/bin/env bash
# Run a subset of the Acceptance Test Harness (ATH) against Jenkins with or without the
# jenkins-rust adapters (tests/compat/README.md).
#
#   run-ath.sh <arm> <test-selection>
#
# Arms:  stock    the pinned plugin set (PCT's mega-plugins), no adapters
#        stage1   + the five adapters at SHADOW / OBSERVE, own services
#        primary  + the five adapters at PRIMARY / DELIVER, own services
#
# <test-selection> is a surefire -Dtest value, for example "core.ArtifactsTest,plugins.PipelineTest".
#
# Everything runs in containers on one private Docker network and no port is published: the
# ATH image (built from the ATH checkout's src/main/resources/ath-container as $ATH_IMAGE), a
# Selenium Firefox, and for the adapter arms the four services. Jenkins under test runs inside
# the ATH container (TYPE=winstone, ATH's default), started fresh for every test with
# PLUGINS_DIR copied into its home; the adapters are configured by the same init hook as PCT
# (tests/compat/pct/init.groovy) through JENKINS_JAVA_OPTS.
#
# Environment: WORK (PCT work dir with mega-plugins/, adapters/, tools/jenkins.war, src/),
# ATH_DIR (an ATH checkout used by this arm only: target/ is written), ATH_IMAGE, IMAGE_TAG (service images), RESULTS.
set -euo pipefail

arm=${1:?arm}
tests=${2:?test selection}
WORK=${WORK:-$HOME/pct-work}
ATH_DIR=${ATH_DIR:?ATH checkout}
ATH_IMAGE=${ATH_IMAGE:?ATH image}
IMAGE_TAG=${IMAGE_TAG:?service image tag}
RESULTS=${RESULTS:-$HOME/ath-work/results}
SELENIUM=${SELENIUM:-selenium/standalone-firefox:4.55.0@sha256:d421ca0bd99ec42f00a11bbf0a440b5427a1a1a912ab976c5f102c07453d04a6}

case $arm in
  stock) stage=off ;;
  stage1) stage=stage1 ;;
  primary) stage=primary ;;
  *) echo "unknown arm $arm" >&2; exit 2 ;;
esac
net="jrath-$arm"
p="jrath-$arm"
out="$RESULTS/$arm"
mkdir -p "$out"

# Inputs for the Jenkins under test, mounted read-only into the ATH container.
jr="$HOME/ath-work/inputs/$arm"
mkdir -p "$jr/plugins" "$jr/hook"
rm -f "$jr"/plugins/*.jpi
cp "$WORK"/mega-plugins/*.jpi "$jr/plugins/"
if [[ $arm != stock ]]; then
  for f in "$WORK"/adapters/*.hpi; do cp "$f" "$jr/plugins/$(basename "$f" .hpi).jpi"; done
fi
cp "$WORK/tools/jenkins.war" "$jr/jenkins.war"
cp "$WORK/src/tests/compat/pct/init.groovy" "$jr/hook/init.groovy"
find "$jr/plugins" -name '*.jpi' -printf '%f\n' | sort > "$out/plugins-dir.txt"

cleanup() {
  local c
  for c in mvn browser logd artifacts fingerprints events; do
    if docker ps -a --format '{{.Names}}' | grep -qx "$p-$c"; then
      [[ $c == mvn || $c == browser ]] || docker logs "$p-$c" 2>&1 | gzip > "$out/service-$c.log.gz" || true
      docker rm -f "$p-$c" > /dev/null
    fi
  done
  docker network rm "$net" > /dev/null 2>&1 || true
}
trap cleanup EXIT
cleanup
docker network create "$net" > /dev/null

docker run -d --name "$p-browser" --network "$net" --shm-size 2g \
  -e SE_NODE_GRID_URL="http://$p-browser:4444" -e SE_SCREEN_WIDTH=1680 -e SE_SCREEN_HEIGHT=1090 \
  -e "SE_JAVA_OPTS=-Xmx256m" "$SELENIUM" > /dev/null

java_opts="-Xmx2g -Djenkins.util.groovy.GroovyHookScript.ROOT_PATH=/home/ath-user/jr/hook -Djr.pct.stage=$stage"
if [[ $stage != off ]]; then
  events_mode=observe
  [[ $stage == primary ]] && events_mode=deliver
  sed "s/^mode = \"observe\"/mode = \"$events_mode\"/" "$WORK/src/config/jr-events.container.toml" \
    > "$jr/jr-events.toml"
  for s in logd artifacts fingerprints; do
    docker run -d --name "$p-$s" --network "$net" "jr-$s:$IMAGE_TAG" > /dev/null
  done
  docker run -d --name "$p-events" --network "$net" \
    -v "$jr/jr-events.toml:/etc/jr/config.toml:ro" "jr-events:$IMAGE_TAG" > /dev/null
  java_opts+=" -Djr.pct.addr.logd=$p-logd:7411 -Djr.pct.addr.artifacts=$p-artifacts:7421"
  java_opts+=" -Djr.pct.addr.fingerprints=$p-fingerprints:7431 -Djr.pct.addr.events=$p-events:7441"
fi

for _ in $(seq 60); do
  docker exec "$p-browser" curl -sf http://localhost:4444/status > /dev/null 2>&1 && break
  sleep 1
done

rm -f "$ATH_DIR"/target/surefire-reports/TEST-*.xml
start=$(date +%s)
set +e
docker run --name "$p-mvn" --network "$net" --shm-size 2g \
  --group-add "$(stat -c %g /var/run/docker.sock)" \
  -e DISPLAY="$p-browser:99.0" -e REMOTE_WEBDRIVER_URL="http://$p-browser:4444/wd/hub" \
  -e JENKINS_LOCAL_HOSTNAME="$p-mvn" -e SELENIUM_PROXY_HOSTNAME="$p-mvn" \
  -e SHARED_DOCKER_SERVICE=true -e DOCKER_FIXTURES_NETWORK="$net" \
  -e PLUGINS_DIR=/home/ath-user/jr/plugins -e JENKINS_JAVA_OPTS="$java_opts" \
  -v "$ATH_DIR:/home/ath-user/sources" -v "$HOME/.m2/repository:/home/ath-user/.m2/repository" \
  -v "$jr:/home/ath-user/jr:ro" -v /var/run/docker.sock:/var/run/docker.sock \
  -w /home/ath-user/sources -u ath-user "$ATH_IMAGE" \
  bash -c "set-java.sh 21 && run.sh remote-webdriver-firefox /home/ath-user/jr/jenkins.war -B -ntp \
    -Dmaven.test.failure.ignore=true -DforkCount=1 -Dtest='$tests' test" > "$out/ath.log" 2>&1
rc=$?
set -e
echo "rc=$rc seconds=$(( $(date +%s) - start ))" > "$out/rc"
mkdir -p "$out/surefire-reports"
cp "$ATH_DIR"/target/surefire-reports/TEST-*.xml "$out/surefire-reports/" 2>/dev/null || true
cp -r "$ATH_DIR"/target/diagnostics "$out/" 2>/dev/null || true
echo "$arm rc=$rc"
