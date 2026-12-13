import assert from "node:assert/strict";
import { test } from "node:test";
import { ref } from "vue";
import { useDiscoverServicesSelection } from "../../../packages/admin-shared/src/composables/useDiscoverServicesSelection";
import {
  buildMappingTargetKey,
  buildDiscoveredServiceTargetKey,
} from "../src/lib/discovery-target";

const row = (port: number, firstSeenAtMs: number, httpStatus = 200) => ({
  host: "127.0.0.1",
  port,
  firstSeenAtMs,
  httpStatus,
  path: "/app",
});
type Row = ReturnType<typeof row>;
const empty = () => ({
  host: "127.0.0.1",
  foundServices: 0,
  services: [] as Row[],
});
const flow = (targets = ref(new Set<string>())) =>
  useDiscoverServicesSelection<Row, ReturnType<typeof empty>>({
    getKey: buildDiscoveredServiceTargetKey,
    isConfigured: (key) => targets.value.has(key),
    getPath: (service) => service.path,
  });

test("root aliases match but separate devices, ports and routes remain candidates", () => {
  const key = buildDiscoveredServiceTargetKey(row(80, 1), "");
  for (const url of [
    "http://127.0.0.1",
    "LOCALHOST:80/",
    "//127.0.0.1:80/",
    "http://localhost./",
    "http://[::ffff:127.0.0.1]:80/",
    "http://[::ffff:7f00:1]/",
  ]) {
    assert.equal(buildMappingTargetKey(url), key);
  }
  for (const url of [
    "192.168.1.2:80",
    "127.0.0.1:81",
    "http://localhost/app",
    "https://localhost:80",
    "bad:port",
    "http://[::1]:80",
    "http://127.0.0.1/?tenant=a",
    "http:///127.0.0.1/",
    "http://127.0.0.1:/",
    "http://127.0.0.1/app/..",
    "http://127.1",
    "http://0177.0.0.1",
    "http://localhost\\",
    "http://local\thost",
  ]) {
    assert.notEqual(buildMappingTargetKey(url), key);
  }
});

test("same history, independent live mappings and visible-only submission", () => {
  const targets = ref(new Set(["127.0.0.1:80"]));
  const proxy = flow(targets);
  const subdomain = flow();
  for (const view of [proxy, subdomain]) {
    view.beginResults(empty());
    for (const service of [
      row(80, 1),
      row(81, 3, 401),
      row(82, 2),
      row(82, 2),
    ]) {
      view.addService(service, empty);
    }
  }
  assert.deepEqual(
    proxy.selectedServices.value.map((s) => s.port),
    [81, 82],
  );
  assert.deepEqual(
    subdomain.selectedServices.value.map((s) => s.port),
    [81, 82, 80],
  );
  proxy.onlyHttp200.value = true;
  proxy.addService(row(83, 4, 403), empty);
  proxy.setAllSelected(true);
  assert.deepEqual(
    proxy.selectedServices.value.map((s) => s.port),
    [82],
  );
  targets.value.add("127.0.0.1:82");
  assert.equal(proxy.isSelectionValid.value, false);
  assert.equal(proxy.discoveredData.value?.services.length, 0);
  proxy.onlyHttp200.value = false;
  assert.deepEqual(
    proxy.discoveredData.value?.services.map((s) => s.port),
    [83, 81],
  );
  assert.equal(subdomain.discoveredData.value?.services.length, 3);
});

test("final response preserves edits, reopening clears old results and filter", () => {
  const view = flow();
  view.openDialog();
  view.onlyHttp200.value = true;
  view.addService(row(80, 1), empty);
  view.selectedServices.value[0]!.path = "/edited";
  view.addService(row(80, 1), empty);
  view.finishResults({ host: "127.0.0.1", foundServices: 1 });
  assert.equal(view.discoveredData.value?.services[0]?.path, "/edited");
  view.closeDialog(true);
  view.openDialog();
  assert.equal(view.onlyHttp200.value, false);
  assert.equal(view.discoveredData.value, null);
  assert.deepEqual(view.selectedServices.value, []);
});
