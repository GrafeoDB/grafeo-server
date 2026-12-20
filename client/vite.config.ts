import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  base: "/studio/",
  // The package's README: kosmeo-view's layout workers run on the dev server only when it is not pre-bundled
  optimizeDeps: {
    exclude: ["@grafeo-db/ui", "kosmeo-view"],
    include: [
      "@grafeo-db/ui > kosmeo-view > graphology",
      "@grafeo-db/ui > kosmeo-view > sigma",
      "@grafeo-db/ui > kosmeo-view > sigma/rendering",
      "@grafeo-db/ui > kosmeo-view > @sigma/node-border",
      "@grafeo-db/ui > kosmeo-view > graphology-layout/circular.js",
      "@grafeo-db/ui > kosmeo-view > graphology-layout/random.js",
    ],
  },
  server: {
    port: 5173,
    proxy: {
      "/query": "http://localhost:7474",
      "/cypher": "http://localhost:7474",
      "/graphql": "http://localhost:7474",
      "/gremlin": "http://localhost:7474",
      "/sparql": "http://localhost:7474",
      "/tx": "http://localhost:7474",
      "/db": "http://localhost:7474",
      "/admin": "http://localhost:7474",
      "/system": "http://localhost:7474",
      "/backups": "http://localhost:7474",
      "/health": "http://localhost:7474",
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
});
