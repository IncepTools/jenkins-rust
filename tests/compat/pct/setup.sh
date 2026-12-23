#!/usr/bin/env bash
# Prepare $WORK for run-arm.sh (tests/compat/README.md). Run from a checkout of this repository
# (made with `git archive`, so the commit is known) on the test machine, after building the
# adapters (`cd java-adapters && ./mvnw -DskipTests package`) and the four service images.
#
#   WORK=~/pct-work tests/compat/pct/setup.sh
#
# Downloads, with their SHA-256 printed for the report: the PCT CLI, the plugin installation
# manager, and the Jenkins war. Resolves bench/plugins.txt into mega-plugins/ and builds
# megawar.war, the war PCT reads to choose plugin versions (--war).
set -euo pipefail

WORK=${WORK:-$HOME/pct-work}
SRC=$(cd "$(dirname "$0")/../../.." && pwd)
JENKINS_VERSION=${JENKINS_VERSION:-2.595}
PCT_VERSION=${PCT_VERSION:-1614.v891225c29865}
PIM_VERSION=${PIM_VERSION:-2.17.0}

mkdir -p "$WORK/tools" "$WORK/adapters" "$WORK/hook" "$WORK/logs"
ln -sfn "$SRC" "$WORK/src"
cd "$WORK/tools"
[[ -f pct.jar ]] || curl -sfL -o pct.jar \
  "https://repo.jenkins-ci.org/releases/org/jenkins-ci/tests/plugins-compat-tester-cli/$PCT_VERSION/plugins-compat-tester-cli-$PCT_VERSION.jar"
[[ -f jenkins-plugin-manager.jar ]] || curl -sfL -o jenkins-plugin-manager.jar \
  "https://github.com/jenkinsci/plugin-installation-manager-tool/releases/download/$PIM_VERSION/jenkins-plugin-manager-$PIM_VERSION.jar"
[[ -f jenkins.war ]] || curl -sfL -o jenkins.war "https://get.jenkins.io/war/$JENKINS_VERSION/jenkins.war"
sha256sum pct.jar jenkins-plugin-manager.jar jenkins.war

cd "$WORK"
if [[ ! -d mega-plugins ]]; then
  # configuration-as-code is not in the top 100, but many plugins have an old version of it as a
  # test dependency, and credentials (which the adapters need) refuses to start next to one older
  # than it asks for. In the megawar, PCT raises that test dependency to this version.
  java -jar tools/jenkins-plugin-manager.jar --war tools/jenkins.war \
    --plugin-file "$SRC/bench/plugins.txt" --plugins configuration-as-code \
    -d mega-plugins > logs/plugin-manager.log 2>&1
fi
sha256sum "$SRC/bench/plugins.txt"

# megawar.war: core plus every resolved plugin, as WEB-INF/plugins/*.hpi (PCT only reads .hpi).
mkdir -p megastage/WEB-INF/plugins
for f in mega-plugins/*.jpi; do
  b=$(basename "$f" .jpi)
  cp "$f" "megastage/WEB-INF/plugins/$b.hpi"
done
cp tools/jenkins.war megawar.war
(cd megastage && zip -q -r ../megawar.war WEB-INF/plugins)

for m in jr-common-adapter jr-logd-adapter jr-artifacts-adapter jr-fingerprints-adapter jr-events-adapter; do
  cp "$SRC/java-adapters/$m/target/$m.hpi" adapters/
done
cp "$SRC/tests/compat/pct/init.groovy" hook/init.groovy
echo "ready: $(find mega-plugins -name "*.jpi" | wc -l) plugins, $(find adapters -name "*.hpi" | wc -l) adapters"
