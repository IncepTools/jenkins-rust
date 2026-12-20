package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.ExtensionList;
import hudson.model.Run;
import io.github.jenkinsrust.shaded.io.grpc.CallOptions;
import io.github.jenkinsrust.shaded.io.grpc.Channel;
import io.github.jenkinsrust.shaded.io.grpc.ClientCall;
import io.github.jenkinsrust.shaded.io.grpc.ClientInterceptor;
import io.github.jenkinsrust.shaded.io.grpc.ForwardingClientCall;
import io.github.jenkinsrust.shaded.io.grpc.Metadata;
import io.github.jenkinsrust.shaded.io.grpc.MethodDescriptor;
import java.util.function.Supplier;
import java.util.logging.Level;
import java.util.logging.Logger;
import java.util.regex.Pattern;

/**
 * W3C trace context propagation from an adapter to its service (roadmap N1, adapter side).
 *
 * <p>A stub carries the build's {@code traceparent} as a call option ({@link #OPTION});
 * {@link #INTERCEPTOR} copies it into the {@code traceparent} request header, which the service
 * uses to make its span a child of the build's trace. Without a value (no {@link TraceparentSource},
 * for example when the OpenTelemetry plugin is not installed) no header is sent and nothing
 * changes.
 */
public final class Traceparent {

    private static final Logger LOGGER = Logger.getLogger(Traceparent.class.getName());

    private Traceparent() {}

    /** Call option holding the traceparent to send; null means none. */
    public static final CallOptions.Key<String> OPTION = CallOptions.Key.create("jr-traceparent");

    /** The W3C request header. */
    public static final Metadata.Key<String> HEADER = Metadata.Key.of("traceparent", Metadata.ASCII_STRING_MARSHALLER);

    /** Version 00 of the W3C format; lower-case hex, as the spec requires. */
    private static final Pattern FORMAT = Pattern.compile("00-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}");

    /**
     * @param value a candidate header value
     * @return whether it is a valid version-00 traceparent with non-zero ids
     */
    public static boolean isValid(@CheckForNull String value) {
        return value != null && FORMAT.matcher(value).matches()
                && !value.substring(3, 35).equals("00000000000000000000000000000000")
                && !value.substring(36, 52).equals("0000000000000000");
    }

    /** Adds the header when the call option holds a valid value. */
    public static final ClientInterceptor INTERCEPTOR = new ClientInterceptor() {
        @Override
        public <Q, R> ClientCall<Q, R> interceptCall(MethodDescriptor<Q, R> method, CallOptions options, Channel next) {
            String value = options.getOption(OPTION);
            ClientCall<Q, R> call = next.newCall(method, options);
            if (!isValid(value)) {
                return call;
            }
            return new ForwardingClientCall.SimpleForwardingClientCall<>(call) {
                @Override
                public void start(Listener<R> listener, Metadata headers) {
                    headers.put(HEADER, value);
                    super.start(listener, headers);
                }
            };
        }
    };

    /**
     * A supplier of the build's traceparent. Until a value is found, the sources are asked before
     * each call, so a span created after the build started is still found. The first valid value
     * is then kept, so the closing calls made after the build's span ended still carry it. Never
     * throws.
     *
     * @param run the build
     * @return the supplier; it returns null while no source knows a valid trace context
     */
    public static @NonNull Supplier<String> forRun(@NonNull Run<?, ?> run) {
        return new Supplier<>() {
            private volatile String found;

            @Override
            public String get() {
                String f = found;
                if (f != null) {
                    return f;
                }
                for (TraceparentSource src : ExtensionList.lookup(TraceparentSource.class)) {
                    try {
                        String v = src.traceparent(run);
                        if (isValid(v)) {
                            found = v;
                            return v;
                        }
                    } catch (RuntimeException | LinkageError e) {
                        LOGGER.log(Level.FINE, "traceparent source " + src.getClass().getName() + " failed", e);
                    }
                }
                return null;
            }
        };
    }
}
