import React from "react";
import ReactDOM from "react-dom/client";
import App, { Badge } from "./App";
import { startIsland } from "./store";

const isBadge = window.location.hash === "#badge";
startIsland();

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>{isBadge ? <Badge /> : <App />}</React.StrictMode>,
);
