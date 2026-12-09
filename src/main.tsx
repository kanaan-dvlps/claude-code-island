import React from "react";
import ReactDOM from "react-dom/client";
import App, { Badge } from "./App";

const isBadge = window.location.hash === "#badge";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>{isBadge ? <Badge /> : <App />}</React.StrictMode>,
);
