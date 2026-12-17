package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.NonNull;

/**
 * The settings that decide how a gRPC channel to a Jenkins Rust service is built. Compared to know
 * when to rebuild the channel. Holds a credential ID, never key material.
 *
 * @param address gRPC target ({@code host:port} or a gRPC target URI)
 * @param tls whether the channel uses TLS
 * @param caPem PEM certificate(s) of the server CA; empty for the JVM's default trust store
 * @param credentialsId ID of a certificate credential for mutual TLS; empty for none
 * @param allowPlaintext whether plaintext is allowed to a non-loopback address (insecure)
 */
public record ChannelSettings(@NonNull String address, boolean tls, @NonNull String caPem,
        @NonNull String credentialsId, boolean allowPlaintext) {

    /** @return a short description, without secrets, for logs and the UI */
    @NonNull
    public String describe() {
        if (!tls) {
            return "plaintext";
        }
        return "TLS" + (credentialsId.isEmpty() ? "" : ", client certificate '" + credentialsId + "'");
    }
}
