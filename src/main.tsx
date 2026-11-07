import React from "react";
import ReactDOM from "react-dom/client";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import Overlay from "./overlay/Overlay";
import Settings from "./settings/Settings";
import "./styles.css";

const label = getCurrentWebviewWindow().label;
document.body.dataset.view = label;

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>{label === "overlay" ? <Overlay /> : <Settings />}</React.StrictMode>,
);
