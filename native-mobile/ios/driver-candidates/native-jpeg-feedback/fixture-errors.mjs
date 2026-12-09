import {registerHooks} from 'node:module';
registerHooks({resolve(specifier,context,next){
  if(specifier==='appium/driver.js'){
    return {shortCircuit:true,url:'data:text/javascript,'+encodeURIComponent(
      'export const errors={InvalidArgumentError:class InvalidArgumentError extends Error{},UnknownError:class UnknownError extends Error{}};')};
  }
  return next(specifier,context);
}});
