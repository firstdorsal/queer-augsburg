import preact from "@preact/preset-vite";
import { visualizer } from "rollup-plugin-visualizer";
import UnpluginInjectPreload from "unplugin-inject-preload/vite";
import { defineConfig, type PluginOption } from "vite";
import { imagetools } from "vite-imagetools";
import { VitePWA } from "vite-plugin-pwa";
import { proxyTarget } from "./src/devProxy";

// A local API server (server/dev/config.example.yml), e.g. QA_DEV_API=http://[::1]:20431. The
// page then talks to the API through the proxy below, on its own origin: the session cookie is
// host-only on the API host and WebAuthn's relying party is the page's host (`localhost`).
const devApi = process.env.QA_DEV_API;

/** config.json for the dev server with the API on the page's own origin (only with QA_DEV_API). */
const devUiConfig = (): PluginOption => ({
    name: "qa-dev-ui-config",
    apply: "serve",
    configureServer(server) {
        server.middlewares.use("/config.json", (req, res) => {
            const origin = `http://${req.headers.host}`;
            res.setHeader("Content-Type", "application/json");
            res.setHeader("Cache-Control", "no-store");
            res.end(JSON.stringify({ qaServerAddress: origin, qaWebAddress: origin }));
        });
    }
});

// https://vitejs.dev/config/
export default defineConfig({
    build: {
        minify: "terser"
    },
    server: {
        port: 20210,
        strictPort: true,
        proxy: {
            "/api": {
                target:
                    devApi === undefined ? "https://api.queer-augsburg.de" : proxyTarget(devApi),
                changeOrigin: true,
                secure: true,
                // The editor's socket (/api/document_sync).
                ws: true
            }
        }
    },
    plugins: [
        devApi !== undefined && devUiConfig(),
        preact(),
        imagetools(),
        visualizer({
            emitFile: true,
            filename: "stats.html"
        }),
        UnpluginInjectPreload({
            files: [
                {
                    entryMatch: /inter-latin.*\.woff2$/,
                    outputMatch: /inter-latin.*\.woff2$/,
                    attributes: {
                        type: "font/woff2",
                        as: "font",
                        crossorigin: "anonymous",
                        "data-font": "Inter"
                    }
                }
            ]
        }),
        VitePWA({
            registerType: "autoUpdate",
            includeAssets: ["icon.png"],
            srcDir: "src",
            devOptions: {
                enabled: true,
                navigateFallbackAllowlist: [/^index.html$/]
            },
            workbox: {
                globPatterns: ["**/*.{js,css,html,ico,png,svg}"],
                // Only editors need it; it would be 700 KB for every guest. Replaces workbox's
                // default ignores, which sw.js and workbox-*.js stay out of anyway.
                globIgnores: ["**/DocumentEditor-*.js", "stats.html"]
            },
            manifest: {
                name: "Queer Augsburg",
                short_name: "Queer Augsburg",
                start_url: "/",
                description: "Alle Treffen von Queer Augsburg auf einen Blick!",
                theme_color: "#ffffff",
                icons: [
                    {
                        src: "logos/pwa-64x64.png",
                        sizes: "64x64",
                        type: "image/png"
                    },
                    {
                        src: "logos/pwa-192x192.png",
                        sizes: "192x192",
                        type: "image/png"
                    },
                    {
                        src: "logos/pwa-512x512.png",
                        sizes: "512x512",
                        type: "image/png"
                    }
                ]
            }
        })
    ],
    resolve: {
        alias: {
            react: "preact/compat",
            "react-dom/test-utils": "preact/test-utils",
            "react-dom": "preact/compat",
            "react/jsx-runtime": "preact/jsx-runtime"
        }
    }
});
