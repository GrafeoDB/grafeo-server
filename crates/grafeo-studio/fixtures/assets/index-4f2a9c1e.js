// A stand-in for the Studio's bundle, long enough for the compression layer.
const root = document.getElementById("root");
const greeting = "Grafeo Studio, a stand-in bundle for the server's tests";
for (const line of [greeting, greeting, greeting, greeting]) {
  root.append(document.createTextNode(line));
}
