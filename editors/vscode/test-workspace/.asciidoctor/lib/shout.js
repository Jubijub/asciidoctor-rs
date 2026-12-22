// An extension of Asciidoctor.js, for the test.
module.exports.register = (registry) => {
  registry.block("shout", function () {
    this.onContext("paragraph");
    this.process((parent, reader) =>
      this.createBlock(parent, "paragraph", reader.getString().toUpperCase()),
    );
  });
};
