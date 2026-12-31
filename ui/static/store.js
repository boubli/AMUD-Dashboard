(function () {
    const csrf = document.querySelector('meta[name="csrf-token"]')?.content || "";
    const copy = document.getElementById("store-copy")?.dataset || {};
    const PAGE = 48;
    const state = {
        catalog: [],
        nodes: [],
        categories: [],
        selected: null,
        tab: "catalog",
        filter: "all",
        category: "",
        shown: PAGE,
    };

    function $(id) { return document.getElementById(id); }

    function t(key, fallback) {
        return copy[key] || fallback;
    }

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

    function mark(el, app) {
        el.innerHTML = "";
        if (app.icon && (app.icon.startsWith("/") || app.icon.startsWith("https://"))) {
            const img = document.createElement("img");
            img.alt = "";
            img.src = app.icon;
            img.addEventListener("error", () => {
                img.remove();
                el.textContent = (app.name || "?").slice(0, 1).toUpperCase();
            });
            el.appendChild(img);
        } else {
            el.textContent = (app.name || "?").slice(0, 1).toUpperCase();
        }
    }

    function visibleApps() {
        const q = ($("store-search").value || "").toLowerCase();
        return state.catalog.filter((app) => {
            if (state.filter === "docker" && !app.docker) return false;
            if (state.filter === "installable" && !app.installable) return false;
            if (state.category && app.category !== state.category) return false;
            if (!q) return true;
            const hay = [app.name, app.description, app.category, (app.licenses || []).join(" "), (app.platforms || []).join(" ")]
                .join(" ")
                .toLowerCase();
            return hay.includes(q);
        });
    }

    function renderCategories() {
        const root = $("store-categories");
        root.innerHTML = "";
        const counts = {};
        state.catalog.forEach((app) => {
            counts[app.category] = (counts[app.category] || 0) + 1;
        });
        const all = document.createElement("button");
        all.type = "button";
        all.className = "store-category" + (state.category ? "" : " is-active");
        all.innerHTML = "<span></span><span></span>";
        all.querySelector("span").textContent = t("all", "All");
        all.querySelectorAll("span")[1].textContent = String(state.catalog.length);
        all.addEventListener("click", () => {
            state.category = "";
            state.shown = PAGE;
            renderCategories();
            renderCatalog();
        });
        root.appendChild(all);
        Object.keys(counts).sort((a, b) => a.localeCompare(b)).forEach((category) => {
            const btn = document.createElement("button");
            btn.type = "button";
            btn.className = "store-category" + (state.category === category ? " is-active" : "");
            btn.innerHTML = "<span></span><span></span>";
            btn.querySelector("span").textContent = category;
            btn.querySelectorAll("span")[1].textContent = String(counts[category]);
            btn.addEventListener("click", () => {
                state.category = category;
                state.shown = PAGE;
                renderCategories();
                renderCatalog();
            });
            root.appendChild(btn);
        });
    }

    function renderCatalog() {
        const apps = visibleApps();
        const grid = $("store-grid");
        grid.innerHTML = "";
        apps.slice(0, state.shown).forEach((app) => {
            const card = document.createElement("article");
            card.className = "glass-panel store-card";
            card.innerHTML = `<div class="store-card-top"><div class="store-mark"></div><div><h3></h3><div class="store-muted"></div></div></div><p></p><div class="store-card-foot"><span class="store-badge"></span><span class="store-badge"></span></div>`;
            mark(card.querySelector(".store-mark"), app);
            card.querySelector("h3").textContent = app.name;
            card.querySelector(".store-muted").textContent = app.category || "";
            card.querySelector("p").textContent = app.description || "";
            const badges = card.querySelectorAll(".store-badge");
            badges[0].textContent = app.installable ? t("ready", "Ready to install") : t("browse", "Browse");
            if (app.installable) badges[0].classList.add("is-ready");
            badges[1].textContent = app.docker ? t("docker", "Docker") : ((app.licenses || [])[0] || "");
            card.addEventListener("click", () => openApp(app.id));
            grid.appendChild(card);
        });
        $("store-more").hidden = apps.length <= state.shown;
        $("store-empty").hidden = apps.length !== 0;
        $("store-count").textContent = String(state.catalog.length);
        $("store-ready-count").textContent = String(state.catalog.filter((app) => app.installable).length);
    }

    function renderMeta(manifest) {
        const meta = $("store-detail-meta");
        meta.innerHTML = "";
        const bits = [];
        if (manifest.version) bits.push(manifest.version);
        (manifest.licenses || []).forEach((license) => bits.push(license));
        if (manifest.docker) bits.push(t("docker", "Docker"));
        bits.forEach((text) => {
            const span = document.createElement("span");
            span.className = "store-badge";
            span.textContent = text;
            meta.appendChild(span);
        });
        const links = $("store-detail-links");
        links.innerHTML = "";
        [["source", manifest.source, t("source", "Source")], ["website", manifest.website, t("website", "Website")]].forEach((item) => {
            if (!item[1] || !(item[1].startsWith("https://") || item[1].startsWith("http://"))) return;
            const a = document.createElement("a");
            a.href = item[1];
            a.target = "_blank";
            a.rel = "noopener noreferrer";
            a.textContent = item[2];
            links.appendChild(a);
        });
    }

    async function openApp(id) {
        const manifest = await api("/api/store/catalog/" + encodeURIComponent(id));
        state.selected = manifest;
        $("store-detail").hidden = false;
        $("store-detail-title").textContent = manifest.name;
        $("store-detail-category").textContent = manifest.category || "";
        $("store-detail-desc").textContent = manifest.description || "";
        mark($("store-detail-mark"), manifest);
        renderMeta(manifest);
        const installable = Boolean(manifest.installable);
        $("store-install-panel").hidden = !installable;
        $("store-link-panel").hidden = installable;
        if (installable) {
            renderForm();
            updateNodeState();
        } else {
            $("store-link-name").value = manifest.name || "";
            $("store-link-url").value = "";
        }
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
                if (!window.confirm(t("proceed", "Proceed with install on") + " " + selectedNode() + "?")) return;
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

    async function addLink(event) {
        event.preventDefault();
        const body = new URLSearchParams();
        body.set("csrf_token", csrf);
        body.set("name", $("store-link-name").value);
        body.set("url", $("store-link-url").value);
        body.set("category", state.selected.category || "General");
        body.set("description", state.selected.description || "");
        body.set("icon", state.selected.icon || "");
        const res = await fetch("/apps", {
            method: "POST",
            headers: { "X-CSRF-Token": csrf },
            body,
            credentials: "same-origin",
            redirect: "follow",
        });
        if (!res.ok) {
            logLine("Could not add the dashboard link.\n");
            return;
        }
        logLine(t("linkAdded", "Dashboard link added.") + "\n");
    }

    function applyCatalog(data) {
        state.catalog = data.apps || [];
        state.nodes = data.nodes || [];
        state.categories = data.categories || [];
        const select = $("store-node");
        const previous = select.value;
        select.innerHTML = "";
        const nodes = state.nodes.length ? state.nodes : [{ id: "Local", store: false }];
        nodes.forEach((node) => {
            const opt = document.createElement("option");
            opt.value = node.id;
            opt.textContent = node.id + " · " + (node.store ? t("storeReady", "Store ready") : t("storeUnavailable", "Store unavailable"));
            select.appendChild(opt);
        });
        if (previous && nodes.some((node) => node.id === previous)) {
            select.value = previous;
        } else {
            const ready = nodes.find((node) => node.store);
            if (ready) select.value = ready.id;
        }
        const directory = data.directory || {};
        if (directory.error && directory.stale) {
            $("store-directory-state").textContent = t("offline", "Showing the last saved catalog");
        } else if (directory.error) {
            $("store-directory-state").textContent = directory.error;
        } else {
            $("store-directory-state").textContent = directory.count
                ? t("directory", "Open-source directory")
                : t("loading", "Loading catalog");
        }
        updateNodeState();
        renderCategories();
        renderCatalog();
    }

    async function loadCatalog() {
        $("store-directory-state").textContent = t("loading", "Loading catalog");
        applyCatalog(await api("/api/store/catalog"));
    }

    function updateNodeState() {
        const node = state.nodes.find((n) => n.id === selectedNode());
        const ready = Boolean(node && node.store);
        const install = $("store-install");
        if (!install) return;
        install.disabled = !ready;
        install.title = ready ? "" : t("nodeBlocked", "This node cannot run Store jobs. Its agent needs Docker, the Docker Compose plugin and the Store catalog.");
    }

    async function loadInstalled() {
        const data = await api("/api/store/installed");
        const root = $("store-installed");
        root.innerHTML = "";
        (data.installed || []).forEach((row) => {
            const el = document.createElement("div");
            el.className = "glass-panel store-row";
            el.innerHTML = `<div><strong></strong><div class="store-muted"></div></div><div class="store-actions"></div>`;
            el.querySelector("strong").textContent = row.app_id;
            el.querySelector(".store-muted").textContent = row.node_id + " · " + row.status + (row.adopted ? " · adopted" : "");
            const actions = el.querySelector(".store-actions");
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
            const empty = document.createElement("p");
            empty.className = "store-empty";
            empty.textContent = t("emptyInstalled", "No Store apps on the lockfile yet.");
            root.appendChild(empty);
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
            document.querySelectorAll("[data-tab]").forEach((tab) => {
                tab.classList.toggle("is-active", tab === btn);
            });
            $("store-catalog-tab").hidden = state.tab !== "catalog";
            $("store-installed-tab").hidden = state.tab !== "installed";
            if (state.tab === "installed") loadInstalled();
        });
    });
    document.querySelectorAll("[data-filter]").forEach((btn) => {
        btn.addEventListener("click", () => {
            state.filter = btn.getAttribute("data-filter");
            state.shown = PAGE;
            document.querySelectorAll("[data-filter]").forEach((chip) => {
                chip.classList.toggle("is-active", chip === btn);
            });
            renderCatalog();
        });
    });
    $("store-search").addEventListener("input", () => {
        state.shown = PAGE;
        renderCatalog();
    });
    $("store-node").addEventListener("change", updateNodeState);
    $("store-advanced").addEventListener("change", renderForm);
    $("store-preview").addEventListener("click", () => preview().catch((err) => logLine(String(err.message || err) + "\n")));
    $("store-install").addEventListener("click", install);
    $("store-adopt").addEventListener("click", adopt);
    $("store-link-panel").addEventListener("submit", (event) => {
        addLink(event).catch((err) => logLine(String(err.message || err) + "\n"));
    });
    $("store-detail-close").addEventListener("click", () => {
        $("store-detail").hidden = true;
        state.selected = null;
    });
    $("store-more").addEventListener("click", () => {
        state.shown += PAGE;
        renderCatalog();
    });
    $("store-refresh").addEventListener("click", async () => {
        try {
            $("store-directory-state").textContent = t("loading", "Loading catalog");
            applyCatalog(await api("/api/store/directory/refresh", { method: "POST", body: "{}" }));
        } catch (err) {
            logLine(String(err.message || err) + "\n");
        }
    });

    loadCatalog().catch((err) => logLine(String(err.message || err) + "\n"));
    loadInstalled().catch(() => {});
})();
