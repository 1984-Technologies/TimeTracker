import { ExtensionApp } from "./app";
import { extensionApi } from "./browser";
import type { BrowserFamily } from "./protocol";

declare const BROWSER_FAMILY: BrowserFamily;
new ExtensionApp(extensionApi(), BROWSER_FAMILY);
