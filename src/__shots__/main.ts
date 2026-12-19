import { mount } from "svelte";
import "../style.css"; import "../desktop-layout.css"; import "../player.css"; import "../dropdown.css"; import "../phone-layout.css";
import Shots from "./Shots.svelte";
mount(Shots, { target: document.getElementById("app")! });
