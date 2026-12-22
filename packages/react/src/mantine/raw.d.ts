// A stylesheet read as text, for the tests that compute what it comes to.
declare module "*.css?raw" {
  const text: string;

  export default text;
}
