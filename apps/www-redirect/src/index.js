export default {
  fetch(request) {
    const url = new URL(request.url);
    url.hostname = "zeronium.sh";
    return Response.redirect(url.toString(), 301);
  },
};
