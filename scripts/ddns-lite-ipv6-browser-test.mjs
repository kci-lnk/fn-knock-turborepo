import assert from "node:assert/strict";
import { writeFile, rm, mkdir } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { chromium } from "playwright";

const root = fileURLToPath(
  new URL("../apps/server-admin-view/", import.meta.url),
);
const file = root + ".ipv6-preview.html";
const out = process.env.DDNS_BROWSER_OUTPUT || "/tmp/fn-knock-ddns-lite";
const server = await createServer({
  root,
  server: { host: "127.0.0.1", port: 0, hmr: false },
});
let browser;
try {
  await mkdir(out, { recursive: true });
  await writeFile(
    file,
    `<!DOCTYPE html><html lang="zh-CN"><meta name="viewport" content="width=device-width, initial-scale=1"><main class="mx-auto max-w-6xl p-4 sm:p-7"><div id="app"></div></main><script type="module">
import {createApp,h} from 'vue'
import {createPinia} from 'pinia'
import {createRouter,createMemoryHistory,RouterView} from 'vue-router'
import {createI18n} from 'vue-i18n'
import {zhCNAdmin} from '../../packages/i18n/src/messages/admin/zh-CN'
import Page from './src/views/DDNSManagement.vue'
import {useConfigStore} from './src/store/config'
import {DDNSAPI} from './src/lib/api/ddns'
import './src/assets/index.css'
const status={enabled:false,lastIP:{ipv4:null,ipv6:null,updated_at:null},lastCheck:{},targets:[]}
Object.assign(DDNSAPI,{getStatus:async()=>status,getProviders:async()=>[],getNetworkInterfaces:async()=>[],getLogs:async()=>[]})
const app=createApp({render:()=>h(RouterView)})
app.use(createPinia()).use(createI18n({legacy:false,locale:'zh-CN',messages:{'zh-CN':{admin:zhCNAdmin,shared:{logViewer:{emptyText:'暂无日志'}},common:{docs:'文档',cancel:'取消',save:'保存'}}}})).use(createRouter({history:createMemoryHistory(),routes:[{path:'/',component:Page}]}))
window.setMode=(target,on)=>useConfigStore().config={runtime_profile:{deployment_target:target},capabilities:{ipv6_listen_enabled:on}}
setMode('fpk-lite',false)
app.mount('#app')
</script></html>`,
  );
  await server.listen();
  browser = await chromium.launch();
  const page = await browser.newPage({
    viewport: { width: 1160, height: 750 },
  });
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await page.route("**/ddns/poll**", (r) =>
    r.fulfill({
      json: {
        success: true,
        data: {
          logs: [],
          status: {
            enabled: false,
            lastIP: { ipv4: null, ipv6: null },
            lastCheck: {},
          },
        },
      },
    }),
  );
  await page.goto(
    "http://127.0.0.1:" +
      server.httpServer.address().port +
      "/.ipv6-preview.html",
  );
  const alert = page.getByRole("alert").filter({ hasText: "监听 IPv6 网络" });
  await alert.waitFor({ timeout: 10000 });
  await page.screenshot({ path: out + "/ddns-lite.png" });
  await page.setViewportSize({ width: 390, height: 844 });
  await page.screenshot({ path: out + "/ddns-lite-mobile.png" });
  assert.ok(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
  );
  for (const [target, on] of [
    ["fpk-lite", true],
    ["fpk", false],
    ["fpk-lite", false],
  ]) {
    await page.evaluate(([t, o]) => window.setMode(t, o), [target, on]);
    await alert.waitFor({
      state: target === "fpk-lite" && !on ? "visible" : "hidden",
      timeout: 2000,
    });
  }
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  await server.close();
  await rm(file, { force: true });
}
