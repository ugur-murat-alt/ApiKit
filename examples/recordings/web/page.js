// The key stays in memory: whoever opens the page later has to know it again.
let key = "";
const find = (id) => document.getElementById(id);

async function ask(path, options = {}) {
  const headers = { "x-api-key": key, ...options.headers };
  const answer = await fetch(path, { ...options, headers });
  if (!answer.ok) {
    const problem = await answer.json().catch(() => ({}));
    throw Object.assign(new Error(problem.detail ?? answer.statusText), { answer });
  }
  return answer;
}

const tus = { "tus-resumable": "1.0.0" };
const wait = (seconds) => new Promise((done) => setTimeout(done, seconds * 1000));

// Send a file, and after every break only what is missing, also after the page
// was closed: the address of the upload is remembered.
async function upload(file, name, progress) {
  const known = `upload:${name}:${file.size}:${file.lastModified}`;
  let address = localStorage.getItem(known);
  if (!address) {
    const text = btoa(String.fromCharCode(...new TextEncoder().encode(name)));
    const headers = {
      ...tus,
      "upload-length": String(file.size),
      "upload-metadata": `filename ${text}`,
    };
    const begun = await ask("uploads", { method: "POST", headers });
    address = new URL(begun.headers.get("location"), begun.url).pathname;
    localStorage.setItem(known, address);
  }
  for (let failures = 0; ; ) {
    try {
      const status = await ask(address, { method: "HEAD", headers: tus });
      let offset = Number(status.headers.get("upload-offset"));
      while (offset < file.size) {
        progress(offset / file.size);
        const piece = await ask(address, {
          method: "PATCH",
          headers: {
            ...tus,
            "content-type": "application/offset+octet-stream",
            "upload-offset": String(offset),
          },
          body: file.slice(offset, offset + 8 * 1024 * 1024),
        });
        offset = Number(piece.headers.get("upload-offset"));
        failures = 0;
      }
      localStorage.removeItem(known);
      return;
    } catch (error) {
      // An answer that says where it stands, a full server or no answer at all
      // pass. Anything else is the last word.
      const { answer } = error;
      const passes = !answer || answer.status >= 500 || answer.headers.has("upload-offset");
      if (!passes) localStorage.removeItem(known);
      if (!passes || failures++ === 8) throw error;
      await wait(Math.min(2 ** failures, 30) / 2);
    }
  }
}

async function show() {
  const recordings = await (await ask("recordings")).json();
  find("recordings").replaceChildren(
    ...recordings.map(({ name, seconds }) => {
      const line = document.createElement("li");
      const listen = document.createElement("button");
      listen.textContent = "Listen";
      listen.addEventListener("click", () =>
        attempt(async () => {
          const answer = await ask(`recordings/${name}/listen`, { method: "POST" });
          const player = find("player");
          player.src = (await answer.json()).url;
          player.hidden = false;
          await player.play();
        }),
      );
      line.append(`${name}, ${seconds} s`, listen);
      return line;
    }),
  );
}

async function attempt(work) {
  find("message").textContent = "";
  try {
    await work();
  } catch (error) {
    find("message").textContent = error.message;
  }
}

find("enter").addEventListener("submit", (event) => {
  event.preventDefault();
  key = find("key").value;
  attempt(async () => {
    await show();
    find("enter").hidden = true;
    find("archive").hidden = false;
  });
});

find("file").addEventListener("change", ({ target }) =>
  attempt(async () => {
    const [file] = target.files;
    if (!file) return;
    const name = file.name.replace(/\.[^.]*$/, "").toLowerCase().replace(/[^a-z0-9]+/g, "-");
    const progress = find("progress");
    progress.hidden = false;
    try {
      await upload(file, name, (part) => (progress.value = part));
      await show();
    } finally {
      progress.hidden = true;
      target.value = "";
    }
  }),
);
