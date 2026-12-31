(function () {
    const csrf = document.querySelector('meta[name="csrf-token"]')?.content || "";
    const state = {
        catalog: [],
        nodes: [],
        selected: null,
        tab: "catalog",
    };

    function $(id) { return document.getElementById(id); }

    async function api(path, options) {
        const opts = options || {};
        const headers = Object.assign({ "X-CSRF-Token": csrf }, opts.headers || {});
        if (opts.body && !headers["Content-Type"]) {
            headers["Content-Type"] = "application/json";
        }
        const res = await fetch(path, Object.assign({}, opts, { headers, credentials: "same-origin" }));
        const data = await res.json().catch(() => ({}));
        if (!res.ok) {
            throw new Error(data.error || ("HTTP " + res.status));
        }
        return data;
    }

    function selectedNode() {
        return $("store-node").value || "Local";
    }

    function collectInputs() {
        const inputs = {};
        document.querySelectorAll("#store-form [data-input]").forEach((el) => {
            inputs[el.getAttribute("data-input")] = el.type === "checkbox" ? String(el.checked) : el.value;
        });
        return inputs;
    }

    function renderCatalog() {
        const q = ($("store-search").value || "").toLowerCase();
        const grid = $("store-grid");
        grid.innerHTML = "";
        state.catalog
            .filter((app) => !q || (app.name + " " + app.description + " " + app.category).toLowerCase().includes(q))
            .forEach((app) => {
                const card = document.createElement("article");
                card.className = "glass-panel store-card";
                card.innerHTML = `<img alt=""><h3></h3><p class="store-muted"></p><button type="button" class="glass-panel topbar-action">Open</button>`;
                const icon = card.querySelector("img");
                if (app.icon && (app.icon.startsWith("/") || app.icon.startsWith("https://"))) {
                    icon.src = app.icon;
                } else {
                    icon.hidden = true;
                }
                card.querySelector("h3").textContent = app.name;
                card.querySelector("p").textContent = app.description;
                card.querySelector("button").addEventListener("click", () => openApp(app.id));
                grid.appendChild(card);
            });
        if (window.lucide) lucide.createIcons();
    }

    async function openApp(id) {
        const manifest = await api("/api/store/catalog/" + encodeURIComponent(id));
        state.selected = manifest;
        $("store-detail").hidden = false;
        $("store-detail-title").textContent = manifest.name + " " + manifest.version;
        $("store-detail-desc").textContent = manifest.description;
        renderForm();
        $("store-plan").hidden = true;
    }

    function renderForm() {
        const advanced = $("store-advanced").checked;
        const form = $("store-form");
        form.innerHTML = "";
        (state.selected.inputs || []).forEach((input) => {
            if (input.advanced && !advanced) return;
            const label = document.createElement("label");
            label.textContent = input.label;
            let field;
            if (input.type === "select") {
                field = document.createElement("select");
                (input.options || []).forEach((opt) => {
                    const o = document.createElement("option");
                    o.value = opt;
                    o.textContent = opt;
                    field.appendChild(o);
                });
            } else if (input.type === "bool") {
                field = document.createElement("input");
                field.type = "checkbox";
                field.checked = input.default === "true" || input.default === "1";
            } else {
                field = document.createElement("input");
                field.type = input.type === "password" ? "password" : "text";
                field.value = input.default || "";
            }
            field.setAttribute("data-input", input.id);
            if (input.required) field.required = true;
            label.appendChild(field);
            form.appendChild(label);
        });
    }

    function logLine(text) {
        const el = $("store-log");
        if (el.dataset.fresh !== "1") {
            el.textContent = "";
            el.dataset.fresh = "1";
        }
        el.textContent += text;
        el.scrollTop = el.scrollHeight;
    }

    function watchJob(jobId) {
        $("store-log").dataset.fresh = "0";
        const src = new EventSource("/api/store/jobs/" + encodeURIComponent(jobId) + "/events");
        src.addEventListener("log", (ev) => {
            const payload = JSON.parse(ev.data);
            if (payload.chunk) logLine(payload.chunk);
            if (payload.state === "succeeded" || payload.state === "failed") {
                src.close();
                loadInstalled();
            }
        });
        src.onerror = () => src.close();
    }

    async function preview() {
        const plan = await api("/api/store/dry-run", {
            method: "POST",
            body: JSON.stringify({
                app_id: state.selected.id,
                node_id: selectedNode(),
                driver: "docker",
                inputs: collectInputs(),
            }),
        });
        $("store-plan").hidden = false;
        $("store-plan").textContent = JSON.stringify(plan, null, 2);
        return plan;
    }

    async function install() {
        try {
            if ($("store-dry-run").checked) {
                await preview();
                if (!window.confirm("Proceed with install on " + selectedNode() + "?")) return;
            }
            const result = await api("/api/store/install", {
                method: "POST",
                body: JSON.stringify({
                    app_id: state.selected.id,
                    node_id: selectedNode(),
                    driver: "docker",
                    inputs: collectInputs(),
                    register: $("store-register").checked,
                }),
            });
            watchJob(result.job_id);
        } catch (err) {
            logLine(String(err.message || err) + "\n");
        }
    }

    async function adopt() {
        try {
            await api("/api/store/adopt", {
                method: "POST",
                body: JSON.stringify({
                    app_id: state.selected.id,
                    node_id: selectedNode(),
                    inputs: collectInputs(),
                    url: $("store-adopt-url").value,
                    api_key: $("store-adopt-secret").value,
                }),
            });
            logLine("Adopted " + state.selected.name + " without installing.\n");
            loadInstalled();
        } catch (err) {
            logLine(String(err.message || err) + "\n");
        }
    }

    async function loadCatalog() {
        const data = await api("/api/store/catalog");
        state.catalog = data.apps || [];
        state.nodes = data.nodes || [];
        const select = $("store-node");
        select.innerHTML = "";
        const nodes = state.nodes.length ? state.nodes : [{ id: "Local", store: false }];
        nodes.forEach((node) => {
            const opt = document.createElement("option");
            opt.value = node.id;
            opt.textContent = node.id + (node.store ? " · Store ready" : " · Store unavailable");
            select.appendChild(opt);
        });
        const ready = nodes.find((node) => node.store);
        if (ready) select.value = ready.id;
        updateNodeState();
        renderCatalog();
    }

    // Installing needs an agent that reports the `store` capability (Docker,
    // the Compose plugin and the catalog). Adopting only writes to AMUD.
    function updateNodeState() {
        const node = state.nodes.find((n) => n.id === selectedNode());
        const ready = Boolean(node && node.store);
        $("store-install").disabled = !ready;
        $("store-install").title = ready
            ? ""
            : "This node cannot run Store jobs. Its agent needs Docker, the Docker Compose plugin and the Store catalog.";
    }

    async function loadInstalled() {
        const data = await api("/api/store/installed");
        const root = $("store-installed");
        root.innerHTML = "";
        (data.installed || []).forEach((row) => {
            const el = document.createElement("div");
            el.className = "glass-panel store-row";
            el.innerHTML = `<div><strong></strong><div class="store-muted"></div></div><div class="store-toolbar"></div>`;
            el.querySelector("strong").textContent = row.app_id;
            el.querySelector(".store-muted").textContent = row.node_id + " · " + row.status + (row.adopted ? " · adopted" : "");
            const actions = el.querySelector(".store-toolbar");
            if (!row.adopted) {
                actions.appendChild(actionBtn("Status", () => runInstalled("status", row)));
                actions.appendChild(actionBtn("Upgrade", () => runInstalled("upgrade", row)));
                actions.appendChild(actionBtn("Remove", () => removeRow(row)));
            } else {
                actions.appendChild(actionBtn("Forget", () => forgetRow(row)));
            }
            actions.appendChild(actionBtn("Register card", () => registerRow(row)));
            root.appendChild(el);
        });
        if (!(data.installed || []).length) {
            root.innerHTML = `<p class="store-muted">No Store apps on the lockfile yet.</p>`;
        }
    }

    function actionBtn(label, onClick) {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "glass-panel topbar-action";
        btn.textContent = label;
        btn.addEventListener("click", onClick);
        return btn;
    }

    async function removeRow(row) {
        try {
            const manifest = await api("/api/store/catalog/" + encodeURIComponent(row.app_id));
            const volumes = (manifest.volumes || []).join(", ") || "its named volumes";
            if (!window.confirm("Remove " + row.app_id + " from " + row.node_id + "? Data volumes (" + volumes + ") are kept.")) {
                return;
            }
            const deleteVolumes = window.confirm("Also delete data volumes (" + volumes + ")? This cannot be undone.");
            const deleteCard = window.confirm("Also delete the dashboard card for " + row.app_id + "?");
            const result = await api("/api/store/remove", {
                method: "POST",
                body: JSON.stringify({
                    app_id: row.app_id,
                    node_id: row.node_id,
                    driver: row.driver === "adopt" ? "docker" : row.driver,
                    delete_volumes: deleteVolumes,
                    delete_card: deleteCard,
                }),
            });
            watchJob(result.job_id);
        } catch (err) {
            logLine(String(err.message || err) + "\n");
        }
    }

    async function forgetRow(row) {
        try {
            if (!window.confirm("Forget adopted app " + row.app_id + " on " + row.node_id + "? The running service is left alone.")) {
                return;
            }
            await api("/api/store/forget", {
                method: "POST",
                body: JSON.stringify({ app_id: row.app_id, node_id: row.node_id }),
            });
            logLine("Forgot " + row.app_id + "\n");
            loadInstalled();
        } catch (err) {
            logLine(String(err.message || err) + "\n");
        }
    }

    async function runInstalled(action, row) {
        try {
            const result = await api("/api/store/" + action, {
                method: "POST",
                body: JSON.stringify({ app_id: row.app_id, node_id: row.node_id, driver: row.driver === "adopt" ? "docker" : row.driver }),
            });
            watchJob(result.job_id);
        } catch (err) {
            logLine(String(err.message || err) + "\n");
        }
    }

    async function registerRow(row) {
        try {
            await api("/api/store/register", {
                method: "POST",
                body: JSON.stringify({ app_id: row.app_id, node_id: row.node_id }),
            });
            logLine("Registered dashboard card for " + row.app_id + "\n");
        } catch (err) {
            logLine(String(err.message || err) + "\n");
        }
    }

    document.querySelectorAll("[data-tab]").forEach((btn) => {
        btn.addEventListener("click", () => {
            state.tab = btn.getAttribute("data-tab");
            $("store-catalog-tab").hidden = state.tab !== "catalog";
            $("store-installed-tab").hidden = state.tab !== "installed";
            if (state.tab === "installed") loadInstalled();
        });
    });
    $("store-search").addEventListener("input", renderCatalog);
    $("store-node").addEventListener("change", updateNodeState);
    $("store-advanced").addEventListener("change", renderForm);
    $("store-preview").addEventListener("click", () => preview().catch((err) => logLine(String(err.message || err) + "\n")));
    $("store-install").addEventListener("click", install);
    $("store-adopt").addEventListener("click", adopt);

    loadCatalog().catch((err) => logLine(String(err.message || err) + "\n"));
    loadInstalled().catch(() => {});
})();
