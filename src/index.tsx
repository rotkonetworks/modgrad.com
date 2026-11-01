import "virtual:uno.css";
import "./app.css";
import { render } from "solid-js/web";
import App from "@/App";

const root = document.getElementById("app")!;
root.textContent = ""; // drop the prerendered text snapshot; the app renders the real page
render(() => <App />, root);
