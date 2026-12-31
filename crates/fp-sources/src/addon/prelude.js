// What a script finds besides the language itself. `host` is this app's side.
(host) => {
  "use strict";
  const asked = new Map();
  let last = 0;

  class Reply {
    #headers;
    #body;
    constructor(status, url, headers, body) {
      this.status = status;
      this.ok = status >= 200 && status < 300;
      this.url = url;
      this.#headers = headers;
      this.#body = body;
      this.headers = {
        get: (name) => {
          name = String(name).toLowerCase();
          const found = this.#headers.find(([n]) => n === name);
          return found ? found[1] : null;
        },
      };
    }
    async text() {
      return this.#body;
    }
    async json() {
      return JSON.parse(this.#body);
    }
  }

  const fetch = (url, options = {}) =>
    new Promise((resolve, reject) => {
      const id = ++last;
      const headers = Object.entries(options.headers ?? {}).map(([n, v]) => [n, String(v)]);
      const refused = host.send(
        id,
        JSON.stringify({
          url: String(url),
          method: String(options.method ?? "GET").toUpperCase(),
          headers,
          body: options.body == null ? null : String(options.body),
          timeout: Number(options.timeout) || null,
        }),
      );
      if (refused) reject(new Error(refused));
      else asked.set(id, { resolve, reject });
    });

  const shown = (v) => {
    if (typeof v === "string") return v;
    if (v instanceof Error) return `${v}`;
    try {
      return JSON.stringify(v) ?? String(v);
    } catch {
      return String(v);
    }
  };
  const log = (...said) => host.log(said.map(shown).join(" "));

  const cache = {
    get(key) {
      const kept = host.recall(String(key));
      return kept == null ? undefined : JSON.parse(kept);
    },
    set(key, value, seconds = 600) {
      host.keep(String(key), JSON.stringify(value) ?? "null", Number(seconds) || 0);
    },
  };

  // A text from the translations, with `values` in place of their {names}.
  const t = (key, values = {}) => {
    const text = host.text(String(key));
    if (text == null) {
      log(`no translation has "${key}"`);
      return String(key);
    }
    return text.replace(/\{(\w+)\}/g, (whole, name) => (Object.hasOwn(values, name) ? String(values[name]) : whole));
  };

  const base64 = (how) => (text) => {
    const [ok, out] = how(String(text));
    if (!ok) throw new Error(out);
    return out;
  };

  Object.assign(globalThis, {
    fetch,
    cache,
    t,
    console: { log, info: log, warn: log, error: log, debug: log },
    atob: base64(host.atob),
    btoa: base64(host.btoa),
  });

  let done;
  return {
    // The answer to request `id`.
    answer(id, status, url, headers, body, error) {
      const waiting = asked.get(id);
      if (!waiting) return;
      asked.delete(id);
      if (error) waiting.reject(new Error(error));
      else waiting.resolve(new Reply(status, url, JSON.parse(headers), body));
    },
    call(f, args) {
      Promise.resolve()
        .then(() => f(...JSON.parse(args)))
        .then(
          (value) => (done = [true, JSON.stringify(value) ?? "null", ""]),
          (e) => (done = [false, e instanceof Error ? e.message : shown(e), String(e?.stack ?? "")]),
        )
        .catch((e) => (done = [false, String(e), ""]));
    },
    done: () => done,
  };
};
