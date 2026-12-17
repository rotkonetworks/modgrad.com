import { Navigate, Router, Route, useLocation } from "@solidjs/router";
import { createEffect, lazy, Suspense, type JSX } from "solid-js";
import Header from "@/components/Header";
import Footer from "@/components/Footer";

// Home is the landing page — import it directly so it paints in the first mount
// (lazy-loading it inserts content after Header/Footer and causes a large CLS).
import Home from "@/pages/Home";
const Docs = lazy(() => import("@/pages/Docs").then((m) => ({ default: m.DocsPage })));
const Research = lazy(() => import("@/pages/Docs").then((m) => ({ default: m.ResearchPage })));
const Contact = lazy(() => import("@/pages/Contact"));
const DemoHub = lazy(() => import("@/pages/Demos").then((m) => ({ default: m.DemoHub })));
const DemoPage = lazy(() => import("@/pages/Demos").then((m) => ({ default: m.DemoPage })));

function Layout(props: { children?: JSX.Element }) {
  const loc = useLocation();
  // Scroll to top on navigation, unless linking to an in-page anchor.
  createEffect((prev) => {
    const path = loc.pathname;
    if (prev && prev !== path && !loc.hash) window.scrollTo({ top: 0 });
    return path;
  });

  return (
    <>
      <Header />
      <main>
        <Suspense>{props.children}</Suspense>
      </main>
      <Footer />
    </>
  );
}

export default function App() {
  return (
    <Router root={Layout}>
      <Route path="/" component={Home} />
      <Route path="/docs" component={Docs} />
      <Route path="/docs/:slug" component={Docs} />
      <Route path="/research" component={Research} />
      <Route path="/research/:slug" component={Research} />
      <Route path="/demos" component={DemoHub} />
      <Route path="/play/*" component={() => <Navigate href="/demos" />} />
      <Route path="/demos/:name" component={DemoPage} />
      <Route path="/contact" component={Contact} />
      <Route path="*" component={Docs} />
    </Router>
  );
}
