import { defineConfig, type Plugin } from "vite";
import solid from "vite-plugin-solid";
import unocss from "unocss/vite";
import { fileURLToPath } from "url";
import { buildCollection, COLLECTIONS, type Collection } from "./docs-build";

/** Exposes each rendered page collection (frontmatter + HTML + TOC) as a virtual module:
 *  virtual:docs (src/docs) and virtual:research (src/research). */
function docsPlugin(): Plugin {
  const ids = new Map<string, Collection>([
    ["\0virtual:docs", "docs"],
    ["\0virtual:research", "research"],
  ]);
  return {
    name: "modgrad-docs",
    resolveId(id) {
      if (id === "virtual:docs" || id === "virtual:research") return "\0" + id;
    },
    load(id) {
      const c = ids.get(id);
      if (!c) return;
      const { pages, sections } = buildCollection(c);
      return `export const pages = ${JSON.stringify(pages)};\nexport const sections = ${JSON.stringify(sections)};`;
    },
    configureServer(server) {
      for (const [id, c] of ids) {
        const dir = COLLECTIONS[c].dir;
        server.watcher.add(dir);
        server.watcher.on("change", (file) => {
          if (file.startsWith(dir) && file.endsWith(".md")) {
            const mod = server.moduleGraph.getModuleById(id);
            if (mod) server.moduleGraph.invalidateModule(mod);
            server.ws.send({ type: "full-reload" });
          }
        });
      }
    },
  };
}

export default defineConfig({
  publicDir: "public",
  resolve: {
    alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) },
  },
  plugins: [unocss(), solid(), docsPlugin()],
});
