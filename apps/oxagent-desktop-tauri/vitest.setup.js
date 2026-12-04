// Polyfill localStorage for happy-dom environment
// happy-dom in vitest may not provide localStorage as a global variable

const store = {};

const localStorageImpl = {
  getItem(key) {
    return Object.prototype.hasOwnProperty.call(store, key) ? store[key] : null;
  },
  setItem(key, value) {
    store[key] = String(value);
  },
  removeItem(key) {
    delete store[key];
  },
  clear() {
    for (const key of Object.keys(store)) {
      delete store[key];
    }
  },
  get length() {
    return Object.keys(store).length;
  },
  key(index) {
    const keys = Object.keys(store);
    return index < keys.length ? keys[index] : null;
  },
};

// Assign to every possible global scope
try {
  if (typeof globalThis !== "undefined" && !globalThis.localStorage) {
    Object.defineProperty(globalThis, "localStorage", {
      value: localStorageImpl,
      writable: true,
      configurable: true,
    });
  }
} catch {
  // ignore
}

try {
  if (typeof window !== "undefined" && !window.localStorage) {
    Object.defineProperty(window, "localStorage", {
      value: localStorageImpl,
      writable: true,
      configurable: true,
    });
  }
} catch {
  // ignore
}

// The blocking dialog functions exist on every browser window and are undefined
// on happy-dom's, so production code that calls `window.confirm(...)` would
// throw here while working in the app. The defaults are the browser's own
// no-input answers: a dismissal for `confirm`, an empty `prompt`, an `alert`
// that draws nothing.
const dialogStubs = {
  confirm: () => false,
  prompt: () => null,
  alert: () => {},
};

for (const [name, impl] of Object.entries(dialogStubs)) {
  for (const scope of [globalThis, typeof window !== "undefined" ? window : null]) {
    if (!scope || typeof scope[name] === "function") continue;
    try {
      Object.defineProperty(scope, name, {
        value: impl,
        writable: true,
        configurable: true,
      });
    } catch {
      // ignore
    }
  }
}