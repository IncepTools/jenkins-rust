package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.shaded.io.grpc.ChannelCredentials;

/**
 * What a channel factory needs: the target and how to secure it.
 *
 * @param address gRPC target
 * @param credentials how the channel is secured (plaintext, TLS or mutual TLS)
 */
public record ChannelTarget(@NonNull String address, @NonNull ChannelCredentials credentials) {}
