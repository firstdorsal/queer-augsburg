import { defineConfig } from "vitest/config";

// Separate from vite.config.ts so the PWA/imagetools plugins stay out of unit tests.
export default defineConfig({
    // As in vite.config.ts, so the component tests (happy-dom) resolve React packages to Preact.
    resolve: {
        alias: {
            react: "preact/compat",
            "react-dom/test-utils": "preact/test-utils",
            "react-dom": "preact/compat",
            "react/jsx-runtime": "preact/jsx-runtime"
        }
    },
    test: {
        // A non-Berlin zone proves that the Europe/Berlin conversion ignores the local zone.
        env: { TZ: "America/Los_Angeles" }
    }
});
