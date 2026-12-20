import { createRoot } from "react-dom/client";
import { YouTubeUpload } from "../src/youtube-upload";

const root = document.getElementById("root");
if (!root) throw new Error("YouTube upload harness root is missing.");

createRoot(root).render(
  <YouTubeUpload
    assetId="asset-1"
    assetTitle="Council Meeting"
    assetReady
    canUpload
  />,
);
