// SPDX-License-Identifier: MIT
import { createContext, memo, useContext, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { createRoot } from "react-dom/client";

const Theme = createContext("light");

function busy(milliseconds) {
  const start = performance.now();
  while (performance.now() - start < milliseconds) {
    // Burn time so the Profiler has something to measure.
  }
}

const Tag = memo(function Tag({ text }) {
  const theme = useContext(Theme);
  return <span id="tag" data-theme={theme}>{text}</span>;
});

function Item({ name }) {
  return <li>{name}</li>;
}

function Box() {
  // Renders alone when the highlight test asks, so that one node is traced.
  const [, tick] = useState(0);
  useEffect(() => {
    window.__tickBox = () => tick((value) => value + 1);
  }, []);
  return <div id="box">box</div>;
}

function Row({ n }) {
  return <div id={`row-${n}`}>row {n}</div>;
}

function Scroller() {
  return <div id="scroller">{[1, 2, 3, 4, 5, 6].map((n) => <Row key={n} n={n} />)}</div>;
}

function FramedContent() {
  return <div id="framed" style={{ padding: 6, margin: 4, background: "#fc6" }}>in a frame</div>;
}

// Reads layout while rendering, after the click handler changed the DOM.
function Measure() {
  const height = document.getElementById("box").offsetHeight;
  return <p id="measured">box is {height}px</p>;
}

function Heavy({ round }) {
  busy(12);
  return <p id="heavy-output">heavy {round}</p>;
}

function Framed() {
  const frame = useRef(null);
  const [body, setBody] = useState(null);
  useEffect(() => {
    const document = frame.current.contentDocument;
    document.body.style.margin = "0";
    setBody(document.body);
  }, []);
  return (
    <>
      <iframe ref={frame} title="framed" />
      {body && createPortal(<FramedContent />, body)}
    </>
  );
}

function App() {
  const [count, setCount] = useState(0);
  const [round, setRound] = useState(0);
  const [measure, setMeasure] = useState(false);
  return (
    <Theme.Provider value="dark">
      <h1 id="title">Fixture</h1>
      <button id="inc" onClick={() => setCount((value) => value + 1)}>count {count}</button>
      <Tag text={`seen ${count}`} />
      <ul id="list">{["a", "b", "c"].map((name) => <Item key={name} name={name} />)}</ul>
      <Box />
      <Scroller />
      <button id="heavy" onClick={() => setRound((value) => value + 1)}>heavy</button>
      <button id="open-window" onClick={() => { window.__opened = String(window.open("/", "aux") !== null); }}>open</button>
      <button
        id="measure"
        onClick={() => {
          // A DOM write, then a render that reads layout: a forced layout in render.
          document.getElementById("box").style.width = "240px";
          setMeasure(true);
        }}
      >
        measure
      </button>
      {measure && <Measure />}
      <Heavy round={round} />
      <Framed />
    </Theme.Provider>
  );
}

createRoot(document.getElementById("root")).render(<App />);
