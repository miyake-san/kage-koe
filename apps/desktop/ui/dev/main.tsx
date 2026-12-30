import { createRoot } from "react-dom/client";

import { App } from "../src/core/app";
import { systemClock } from "../src/core/clock";
import "../src/style.css";
import { Main } from "../src/ui/Main";
import { watchWindow } from "../src/window";
import { FakeRust, MARK } from "./fake";

// `?cena=`: normal, vazio, erro ou permissoes.
const fake = new FakeRust(new URLSearchParams(location.search).get("cena") ?? "normal");
const app = new App(fake, systemClock);
watchWindow(app);
void app.start();
// Para simular, no console, outro programa editando as notas ou um disco com defeito.
Object.assign(window, { [MARK]: fake });

const root = document.getElementById("root");
if (root) createRoot(root).render(<Main app={app} audioUrl={fake.audioUrl} />);
