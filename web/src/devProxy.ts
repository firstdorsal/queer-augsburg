// The target of the dev server's API proxy (vite.config.ts); not part of the app bundle.

/** The port a URL without one uses; `URL` leaves `port` empty then. */
const DEFAULT_PORTS: Readonly<Record<string, number>> = { "http:": 80, "https:": 443 };

/** The proxy's target. Vite's proxy resolves a URL's hostname as is, and "[::1]" with its
 * brackets is no host name, so an IPv6 literal goes as host and port. */
export const proxyTarget = (url: string) => {
    const { protocol, hostname, port } = new URL(url);
    const defaultPort = DEFAULT_PORTS[protocol];
    if (defaultPort === undefined) {
        throw new Error(`QA_DEV_API must be an http or https URL, not ${protocol}`);
    }
    return {
        protocol,
        host: hostname.replace(/^\[(.*)\]$/, "$1"),
        port: port === "" ? defaultPort : Number(port)
    };
};
