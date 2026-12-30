import { createRoot } from "react-dom/client";

import { App } from "./core/app";
import { systemClock } from "./core/clock";
import { tauriApi } from "./ipc/api";
import "./style.css";
import { Main } from "./ui/Main";
import { watchWindow } from "./window";

const app = new App(tauriApi, systemClock);
watchWindow(app);
void app.start();

const root = document.getElementById("root");
if (root) createRoot(root).render(<Main app={app} audioUrl={tauriApi.audioUrl} />);
