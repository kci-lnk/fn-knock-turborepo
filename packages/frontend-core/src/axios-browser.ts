// Both browser apps use Axios's default XMLHttpRequest transport, including
// upload progress. Omit the unused fetch fallback from production bundles.
export const axiosBrowser = {
  name: "axios-browser-xhr",
  apply: "build" as const,
  enforce: "pre" as const,
  load(id: string) {
    if (id.split("\\").join("/").endsWith("/axios/lib/adapters/fetch.js")) {
      return `
        export const getFetch = () => false;
        export const isFetchAdapter = () => false;
      `;
    }
  },
};
