import AsyncStorage from '@react-native-async-storage/async-storage';
import * as SecureStore from 'expo-secure-store';
import {updateRoutes,loadRoamingCapability,getOrCreateRoamingDeviceSecret, saveRoamingCapability} from './storage';
import type {RoamingCapability} from './types';
jest.mock('@react-native-async-storage/async-storage', () => require('@react-native-async-storage/async-storage/jest/async-storage-mock'));
jest.mock('../../shared/storage/storage', () => ({sessionStorageKey:(key:string)=>key}));
const mockSecure = new Map<string,string>();
jest.mock('expo-secure-store',()=>({
  getItemAsync: jest.fn(async (key:string)=>mockSecure.get(key) ?? null),
  setItemAsync: jest.fn(async (key:string,value:string)=>{mockSecure.set(key,value);}),
}));
beforeEach(async()=>{await AsyncStorage.clear();mockSecure.clear();jest.clearAllMocks();});
test('eight concurrent first board preparations use exactly one persisted device key',async()=>{
  let next=0; const create=jest.fn(()=>new Uint8Array(32).fill(++next));
  const keys=await Promise.all(Array.from({length:8},()=>getOrCreateRoamingDeviceSecret(create)));
  expect(create).toHaveBeenCalledTimes(1);
  expect(SecureStore.setItemAsync).toHaveBeenCalledTimes(1);
  for(const key of keys) expect(key).toEqual(keys[0]);
  expect(await getOrCreateRoamingDeviceSecret(create)).toEqual(keys[0]);
  expect(create).toHaveBeenCalledTimes(1);
});
test('parallel capability writes preserve every board in the cleanup index',async()=>{
  await Promise.all(['a','b','c'].map(boardId=>saveRoamingCapability({boardId,boardKey:'key'} as RoamingCapability)));
  expect(JSON.parse((await AsyncStorage.getItem('roaming/capability-index'))!)).toEqual(['a','b','c']);
});
test('stale relay metadata cannot replace a newer epoch or rotate its key',async()=>{
  const capability={boardId:'a',boardKey:'new-key',boardTag:'tag',capabilityEpoch:2,
    relays:['r1','r2'],eventKind:1979,writerPublicKeys:[]} as unknown as RoamingCapability;
  await saveRoamingCapability(capability);
  await expect(saveRoamingCapability({...capability,capabilityEpoch:1,boardKey:'old-key'})).rejects.toThrow('устаревшее');
  await expect(saveRoamingCapability({...capability,boardKey:'other-key'})).rejects.toThrow('без нового');
  expect(mockSecure.get('p2pkanban.mobile.roaming-capability.v1.a')).toBe('new-key');
});
test('a late route refresh cannot restore write permission or roll back an epoch',async()=>{
 const old={boardId:'a',workspaceId:'w',boardKey:'secret',boardTag:'tag',capabilityEpoch:2,canWrite:true,relays:['a','b'],minimumRelayAcks:2,eventKind:1979,writerPublicKeys:[]} as unknown as RoamingCapability;
 await saveRoamingCapability({...old,canWrite:false});
 await updateRoutes({...old,relays:['c','d'],minimumRelayAcks:1});
 expect(await loadRoamingCapability('a')).toMatchObject({canWrite:false,minimumRelayAcks:2,relays:['a','b','c','d']});
 await saveRoamingCapability({...old,capabilityEpoch:3,boardKey:'new'});
 await updateRoutes({...old,relays:['late']});
 expect(await loadRoamingCapability('a')).toMatchObject({capabilityEpoch:3,relays:['a','b']});
});
