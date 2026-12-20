# Test controller for the local stack: Jenkins LTS with the four adapter plugins built from this
# repository, configured by JCasC (docker/jenkins/casc.yaml). For local testing only.
# Build:  docker compose --profile jenkins build jenkins
#
# Three images come from this file. The `stock` stage is the same controller without the adapter
# plugins: the reference side of the equivalence profile (tests/equivalence/README.md). The
# `validator` stage adds the Declarative Pipeline plugin, for comparing jr-jenkinsfile. The last
# stage adds the adapters and is the default build target; new stages go above it.
#
# Stage 1 builds the adapters with JDK 21 (the host may have an older JDK). Tests are skipped
# here; they run in CI and with `make test`.

# The adapters' baseline is 2.580.3 (java-adapters/*/pom.xml); keep this at or above it.
# Declared before the first FROM so the runtime stage's FROM can use it.
ARG JENKINS_VERSION=2.580.3

FROM maven:3.9-eclipse-temurin-21 AS adapters
WORKDIR /src
COPY proto ./proto
COPY java-adapters ./java-adapters
RUN --mount=type=cache,target=/root/.m2 \
    cd java-adapters && mvn -B -ntp -DskipTests -Dspotbugs.skip=true package \
    && mkdir /plugins \
    && for m in jr-common-adapter jr-logd-adapter jr-artifacts-adapter jr-fingerprints-adapter jr-events-adapter; do \
         cp "$m/target/$m.hpi" "/plugins/$m.jpi"; \
       done

FROM jenkins/jenkins:${JENKINS_VERSION}-jdk21 AS stock
# The upstream image lags Debian security updates between rebuilds; apply the ones that exist.
# git-lfs is removed: this controller never checks out code, and the bundled binary carries Go
# library CVEs that only a new git-lfs release fixes.
USER root
RUN apt-get update \
    && apt-get upgrade -y --no-install-recommends \
    && rm -f /usr/local/bin/git-lfs \
    && rm -rf /var/lib/apt/lists/*
USER jenkins
# Plugins the adapters depend on, plus Pipeline and JCasC to drive the stack. Versions are
# resolved by jenkins-plugin-cli for this Jenkins version.
COPY docker/jenkins/plugins.txt /usr/share/jenkins/ref/plugins.txt
RUN jenkins-plugin-cli --plugin-file /usr/share/jenkins/ref/plugins.txt
ENV JAVA_OPTS="-Djenkins.install.runSetupWizard=false"

# Reference validator for jr-jenkinsfile (compose profile "jenkinsfile"): the stock controller
# plus the Declarative Pipeline plugin, whose /pipeline-model-converter/validate endpoint is the
# linter jr-jenkinsfile is compared with, and a few popular step-providing plugins so the
# exported step catalogue covers them (docs/components/jenkinsfile.md, "Correctness check").
FROM stock AS validator
COPY docker/jenkins/jenkinsfile/plugins.txt /usr/share/jenkins/ref/validator-plugins.txt
RUN jenkins-plugin-cli --plugin-file /usr/share/jenkins/ref/validator-plugins.txt

# The test controller: the stock stage plus the four adapter plugins and their JCasC.
FROM stock
COPY --from=adapters /plugins/ /usr/share/jenkins/ref/plugins/
COPY docker/jenkins/casc.yaml /usr/share/jenkins/ref/casc.yaml
ENV CASC_JENKINS_CONFIG=/var/jenkins_home/casc.yaml
