// XHR exposes byte progress even on Android browsers without a fetch body reader.
// Its built-in timeout is a total deadline, so keep our own inactivity timer.
export function downloadBlob(url, idleMs = 120000) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    let timer;
    let loaded = 0;
    const arm = () => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        reject(new Error("Download stalled"));
        xhr.abort();
      }, idleMs);
    };
    xhr.open("GET", url);
    xhr.responseType = "blob";
    xhr.onreadystatechange = () => {
      if (xhr.readyState !== 2) return;
      if (xhr.status && (xhr.status < 200 || xhr.status >= 300)) {
        resolve({ status: xhr.status });
        xhr.abort(); // Do not wait for or save an HTTP error body.
      } else {
        arm(); // Headers arrived; now bound the wait for the first byte.
      }
    };
    xhr.onprogress = (e) => {
      if (e.loaded > loaded) {
        loaded = e.loaded;
        arm();
      }
    };
    xhr.onload = () => resolve({ status: xhr.status, blob: xhr.response });
    xhr.onerror = xhr.onabort = () => reject(new Error("Download interrupted"));
    xhr.onloadend = () => clearTimeout(timer);
    arm();
    try { xhr.send(); } catch (e) { clearTimeout(timer); reject(e); }
  });
}
