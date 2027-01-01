import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "vite";
import solid from "vite-plugin-solid";

export default defineConfig({
  plugins: [solid(), tailwindcss()],
  // For `npm run dev`, beside a `factory-ui` that runs. It checks the Host, so it must see its own.
  server: { proxy: { "/api": { target: "http://127.0.0.1:4177", changeOrigin: true } } },
  build: {
    modulePreload: false,
    // Fixed names: the program has these files built in (src/http.rs).
    rollupOptions: {
      output: { entryFileNames: "app.js", chunkFileNames: "app-[name].js", assetFileNames: "app.[ext]" },
    },
  },
});
