import { describe, expect, it } from "vitest";
import { proxyTarget } from "./devProxy";

describe("the dev proxy's target (QA_DEV_API)", () => {
    it.each([
        ["an IPv6 literal with a port", "http://[::1]:20431", "http:", "::1", 20431],
        ["an IPv6 literal without a port", "http://[::1]", "http:", "::1", 80],
        ["a host name with a port", "http://localhost:20431", "http:", "localhost", 20431],
        ["https without a port", "https://api.example.org", "https:", "api.example.org", 443],
        ["http's own port written out", "http://localhost:80", "http:", "localhost", 80]
    ])("%s", (_name, url, protocol, host, port) => {
        expect(proxyTarget(url)).toEqual({ protocol, host, port });
    });

    it("refuses a scheme without a known default port", () => {
        expect(() => proxyTarget("ftp://[::1]")).toThrow(/http or https/);
    });
});
